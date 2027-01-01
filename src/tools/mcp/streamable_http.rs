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
//! Issue #204 requires that [`rustx_host::tools::ToolSettlement::Unconfirmed`]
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
    InsufficientScopeError, SseError, StreamableHttpClient, StreamableHttpError,
    StreamableHttpPostResponse, StreamableHttpResponseLimits,
};
use sse_stream::Sse;
use tokio::sync::Semaphore;
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};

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

type SseStream = BoxStream<'static, Result<Sse, SseError>>;
type CustomHeaders = HashMap<HeaderName, HeaderValue>;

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

struct RequestLifecycle {
    terminate: CancellationToken,
    release: Arc<ReleaseLatch>,
    phase: RequestPhase,
    #[cfg(test)]
    method: Option<String>,
    admitted: bool,
    awaiting_admission: bool,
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

    const fn forgettable(&self) -> bool {
        matches!(self.phase, RequestPhase::Released) && !self.admitted && !self.awaiting_admission
    }
}

#[derive(Default)]
struct OwnershipState {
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

pub(crate) enum LocalRequestTermination {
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

    pub(crate) const fn awaits_release(&self) -> bool {
        matches!(self, Self::TerminatedPendingRelease(_))
    }

    pub(crate) async fn settled(&self) {
        match self {
            Self::NoLocalOwnership | Self::AlreadyReleased => (),
            Self::TerminatedPendingRelease(latch) => latch.released().await,
        }
    }
}

pub(crate) struct McpRequestAdmission {
    ownership: Arc<McpHttpRequestOwnership>,
    id: RequestId,
}

impl McpRequestAdmission {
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
    ownership: Option<Arc<McpHttpRequestOwnership>>,
    id: Option<RequestId>,
    terminate: CancellationToken,
}

impl DispatchOwnership {
    pub(crate) fn none() -> Self {
        Self {
            ownership: None,
            id: None,
            terminate: CancellationToken::new(),
        }
    }

    pub(crate) fn terminated(&self) -> bool {
        self.terminate.is_cancelled()
    }

    #[cfg(test)]
    pub(crate) const fn termination(&self) -> &CancellationToken {
        &self.terminate
    }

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

pub(crate) enum OutboundDispatch {
    /// The request may go to the transport; the guard owns it until the
    /// outbound send future resolves, refuses, or is dropped.
    Owned(DispatchOwnership),
    Refused,
}

impl McpHttpRequestOwnership {
    pub(crate) fn admit(self: &Arc<Self>, id: &RequestId) -> McpRequestAdmission {
        {
            let mut state = self.state.lock().expect("MCP HTTP ownership lock poisoned");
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
            return OutboundDispatch::Refused;
        }
        let entry = state.requests.entry(id.clone()).or_insert_with(|| {
            let mut fresh = RequestLifecycle::new(RequestPhase::AwaitingDispatch);
            fresh.awaiting_admission = true;
            fresh
        });
        let refused = if entry.terminate.is_cancelled() {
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
            return RequestOwnershipGuard {
                ownership: None,
                id,
                terminate: CancellationToken::new(),
            };
        };
        if !matches!(entry.phase, RequestPhase::DispatchOwned) {
            let refused = CancellationToken::new();
            refused.cancel();
            return RequestOwnershipGuard {
                ownership: None,
                id,
                terminate: refused,
            };
        }
        entry.phase = RequestPhase::HttpOwned;
        let terminate = entry.terminate.clone();
        drop(state);
        RequestOwnershipGuard {
            ownership: Some(Arc::clone(self)),
            id,
            terminate,
        }
    }

    fn terminate(&self, id: &RequestId) -> LocalRequestTermination {
        let mut state = self.state.lock().expect("MCP HTTP ownership lock poisoned");
        let Some(entry) = state.requests.get_mut(id) else {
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

    fn release_admission(&self, id: &RequestId) {
        let mut state = self.state.lock().expect("MCP HTTP ownership lock poisoned");
        let Some(entry) = state.requests.get_mut(id) else {
            return;
        };
        entry.admitted = false;
        Self::settle_entry(&mut state, id);
    }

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

    #[cfg(test)]
    pub(crate) fn outstanding_requests(&self) -> usize {
        self.state
            .lock()
            .expect("MCP HTTP ownership lock poisoned")
            .requests
            .len()
    }

    #[cfg(test)]
    fn phase_of(&self, id: &RequestId) -> Option<RequestPhase> {
        self.state
            .lock()
            .expect("MCP HTTP ownership lock poisoned")
            .requests
            .get(id)
            .map(|entry| entry.phase)
    }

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
    pub(crate) oauth: Option<(crate::mcp_oauth::Grant, crate::credentials::OauthRedactions)>,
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

pub(crate) fn workspace_endpoint_allowed(endpoint: &str) -> bool {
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
    async fn observe_authorization<T>(
        &self,
        token: Option<&str>,
        response: Result<T, StreamableHttpError<reqwest::Error>>,
    ) -> Result<T, StreamableHttpError<reqwest::Error>> {
        if let (Some((grant, _)), Some(token)) = (&self.oauth, token) {
            match &response {
                Err(StreamableHttpError::AuthRequired(_)) => {
                    let _ = grant.reject(token).await;
                }
                Err(StreamableHttpError::InsufficientScope(error)) => {
                    let message = if grant
                        .record_rejection(token, Some(&error.www_authenticate_header))
                        .await
                        .is_ok()
                    {
                        super::diagnostics::INSUFFICIENT_SCOPE
                    } else {
                        ""
                    };
                    return Err(StreamableHttpError::InsufficientScope(
                        InsufficientScopeError::new(message.into(), None),
                    ));
                }
                _ => {}
            }
        }
        response
    }

    async fn authorization(
        &self,
        header: Option<String>,
    ) -> Result<Option<String>, StreamableHttpError<reqwest::Error>> {
        let Some((grant, redactions)) = &self.oauth else {
            return Ok(header);
        };
        let token = Box::pin(grant.token()).await.map_err(|_| {
            StreamableHttpError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Check credentials in MCP connection settings",
            ))
        })?;
        redactions.remember(&token);
        Ok(Some(token))
    }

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
                oauth: None,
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
            let auth_header = self.authorization(auth_header).await?;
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
                auth_header.is_some() || self.oauth.is_some(),
                &custom_headers,
            )?;
            let response = client
                .post_message_with_response_limits(
                    uri,
                    outbound,
                    session_id,
                    auth_header.clone(),
                    custom_headers,
                    limits,
                )
                .await;
            self.observe_authorization(auth_header.as_deref(), response)
                .await
        };
        Box::pin(self.owned_post(&message, post)).await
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
            auth_header.is_some() || self.oauth.is_some(),
            &custom_headers,
        )?;
        // rmcp has already stopped its POSTs/streams before this callback.
        // A slow remote DELETE must not hold the old Conversation's local
        // shutdown open for the SDK's full five-second cleanup allowance.
        match tokio::time::timeout(REMOTE_SESSION_CLEANUP_TIMEOUT, async {
            client
                .delete_session(
                    uri,
                    session_id,
                    self.authorization(auth_header).await?,
                    custom_headers,
                )
                .await
        })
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
            auth_header.is_some() || self.oauth.is_some(),
            &custom_headers,
        )?;
        let auth_header = self.authorization(auth_header).await?;
        let response = client
            .get_stream(
                uri,
                session_id,
                last_event_id,
                auth_header.clone(),
                custom_headers,
            )
            .await;
        let stream = self
            .observe_authorization(auth_header.as_deref(), response)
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
            auth_header.is_some() || self.oauth.is_some(),
            &custom_headers,
        )?;
        let auth_header = self.authorization(auth_header).await?;
        let response = client
            .get_stream_with_max_sse_event_size(
                uri,
                session_id,
                last_event_id,
                auth_header.clone(),
                custom_headers,
                max_sse_event_size,
            )
            .await;
        let stream = self
            .observe_authorization(auth_header.as_deref(), response)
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
            drop(
                tokio::net::TcpListener::bind((private, port))
                    .await
                    .unwrap(),
            );
            std::net::IpAddr::V4(private)
        } else {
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
            policy: rustx_transcript::tools::types::ToolInvocationPolicy::default(),
            permissions: None,
            selection: None,
            resources: true,
            paused: false,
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

    fn dispatch(ownership: &Arc<McpHttpRequestOwnership>, value: i64) -> super::DispatchOwnership {
        match ownership.begin_dispatch(&id(value)) {
            OutboundDispatch::Owned(guard) => guard,
            OutboundDispatch::Refused => panic!("request {value} must be dispatchable"),
        }
    }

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

    #[tokio::test]
    async fn the_release_proof_resolves_only_after_every_local_owner_is_dropped() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let admission = ownership.admit(&id(1));
        let dispatching = dispatch(&ownership, 1);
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

    #[tokio::test]
    async fn a_stale_outbound_continuation_never_resurrects_a_terminal_request() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let admission = ownership.admit(&id(31));
        let termination = admission.terminate();
        drop(admission);
        assert_eq!(
            ownership.phase_of(&id(31)),
            Some(RequestPhase::AwaitingDispatch),
            "the entry outlives the admission precisely because a participant may still act"
        );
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
        ownership.no_further_dispatch();
        assert!(
            matches!(ownership.begin_dispatch(&id(31)), OutboundDispatch::Refused),
            "a terminal request id never transitions back to executable"
        );
        assert_eq!(ownership.outstanding_requests(), 0);
    }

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
        let release_proof = admission.terminate();
        assert!(matches!(
            release_proof,
            LocalRequestTermination::AlreadyReleased
        ));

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
        drop(stale);
        assert_eq!(ownership.phase_of(&id(41)), Some(RequestPhase::Released));
        release_proof.settled().await;
        assert!(
            matches!(ownership.begin_dispatch(&id(41)), OutboundDispatch::Refused),
            "one request id gets one monotone lifecycle"
        );
        assert_eq!(ownership.phase_of(&id(41)), Some(RequestPhase::Released));
        drop(admission);
        assert_eq!(ownership.outstanding_requests(), 0);
    }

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

    #[tokio::test]
    async fn many_cancellation_races_stay_bounded_by_the_in_flight_set() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        for value in 0..2_000 {
            let admission = ownership.admit(&id(value));
            let dispatching = dispatch(&ownership, value);
            let guard = ownership.register(id(value));
            if value % 2 == 0 {
                drop(guard);
                drop(dispatching);
                assert!(matches!(
                    admission.terminate(),
                    LocalRequestTermination::AlreadyReleased
                ));
            } else {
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
        drop(duplicate);
        assert_eq!(ownership.phase_of(&id(5)), Some(RequestPhase::HttpOwned));
        drop(live);
        assert_eq!(ownership.phase_of(&id(5)), Some(RequestPhase::Released));
        drop(dispatching);
        drop(admission);
        assert_eq!(ownership.outstanding_requests(), 0);
    }

    #[tokio::test]
    async fn an_untracked_request_creates_no_lifecycle_state() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let guard = ownership.register(id(11));
        assert!(!guard.terminate.is_cancelled());
        assert_eq!(ownership.outstanding_requests(), 0);
        drop(guard);
        assert_eq!(ownership.outstanding_requests(), 0);
    }

    #[tokio::test]
    async fn close_terminates_and_clears_what_the_generation_still_owns() {
        let ownership = Arc::new(McpHttpRequestOwnership::default());
        let admissions: Vec<_> = (1..=5).map(|value| ownership.admit(&id(value))).collect();
        let dispatches: Vec<_> = (1..=5).map(|value| dispatch(&ownership, value)).collect();
        let guards: Vec<_> = (1..=5).map(|value| ownership.register(id(value))).collect();
        assert!(matches!(
            ownership.begin_dispatch(&id(99)),
            OutboundDispatch::Owned(_)
        ));
        ownership.terminate_all();
        assert!(guards.iter().all(|guard| guard.terminate.is_cancelled()));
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

    trait McpRequestAdmissionExt {
        fn terminate_admission(&self) -> LocalRequestTermination;
    }

    impl McpRequestAdmissionExt for super::McpRequestAdmission {
        fn terminate_admission(&self) -> LocalRequestTermination {
            self.terminate()
        }
    }
}
