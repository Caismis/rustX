//! MCP connection generations and bounded local reconnection (Issue #205).
//!
//! # What a connection generation is
//!
//! One [`McpConnectionGeneration`] is exactly **one concrete negotiated
//! transport/session authority**: one spawned stdio unit or one Streamable
//! HTTP session, its completed protocol handshake, its negotiated revision,
//! its rmcp peer, and its own protocol-corruption observation seam. A
//! generation is never repaired: it is either live or dead, and a dead one
//! is retired and replaced.
//!
//! # Why the connection is a separate owner
//!
//! Before Issue #205 an MCP executor captured one `Arc<McpServerRuntime>`
//! permanently, so a transport that died left every discovered tool of that
//! server pointing at a corpse forever. The catalog and the transport were
//! also the same mutable value, which collapses two facts that must stay
//! apart:
//!
//! ```text
//! capability knowledge   -> the published capability generation
//!                           (last-known-good; owned by the capability
//!                            coordinator's candidate/commit transaction)
//!
//! transport availability -> the current connection generation
//!                           (owned here; replaceable without touching
//!                            capability knowledge at all)
//! ```
//!
//! [`McpConnection`] is the **stable connection owner** that closes that
//! gap. Executors bind to the connection, never to a transport generation,
//! and resolve the authoritative generation at the instant they dispatch.
//! A published capability generation therefore keeps serving tool calls
//! across a transport replacement, and a dead transport never becomes a
//! reason to erase validated capability knowledge.
//!
//! # Reconnect is not replay
//!
//! ```text
//! Generation N
//!   |
//!   +-- ToolCall A dispatched            (effect frontier crossed)
//!   |
//!   X   transport lost
//!   |
//!   +-- A settles OutcomeUnknown         (the call's own future; terminal)
//!   |
//!   v
//! Generation N+1 established
//!   |
//!   `-- ToolCall B dispatched normally
//! ```
//!
//! Reconnection is **only** reachable from [`McpConnection::acquire`], which
//! is called by a *new* dispatch **before** that dispatch crosses its own
//! effect frontier. There is no queue of in-flight requests, no
//! correlation-id carry-over, and no resubmission path of any kind: a
//! request that already crossed the frontier lives entirely inside its own
//! execution future, which has already reached a terminal classification by
//! the time any replacement generation exists. No code path can hand a
//! previously dispatched `tools/call` to a new generation.
//!
//! # Boundedness and ownership
//!
//! Reconnection is bounded by construction: **at most one connect attempt
//! per dispatch**, driven inline by the dispatching execution future. There
//! is no reconnect loop, no backoff timer, no detached reconnect task, and
//! no background health prober — so there is no task lifetime to own beyond
//! the tool execution that asked for a transport. A failed attempt fails
//! that one dispatch (pre-frontier, an ordinary `Failed`), and the next
//! dispatch may try again.
//!
//! Physical ownership of every generation this connection ever established
//! stays with the connection: [`McpConnection::close`] drives the current
//! generation *and* every generation retired but not yet closed to the same
//! physical settlement proof the capability drain has always required.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;

use crate::runtime::identity::McpServerId;
use crate::tools::mcp::{
    McpError, McpInvalidationState, McpServerBinding, McpServerRuntime, OwnedConnect,
};
use crate::tools::workspace::Workspace;
use rustx_transcript::runtime::cancellation::CancellationSignal;

pub(super) mod catalog;
#[cfg(all(test, feature = "mcp-fixture"))]
mod catalog_tests;

const MAX_RETAINED_CONNECTION_FACTS: usize = 32;

const MAX_RENDERED_CONNECTION_FACTS: usize = 4;

#[derive(Debug)]
pub(crate) struct McpConnectionGeneration {
    generation: u64,
    runtime: Arc<McpServerRuntime>,
}

impl McpConnectionGeneration {
    pub(crate) const fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn runtime(&self) -> &Arc<McpServerRuntime> {
        &self.runtime
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum McpConnectionFact {
    Established {
        generation: u64,
        protocol_version: String,
    },
    Lost {
        generation: u64,
        reason: String,
    },
    Unavailable {
        reason: String,
    },
}

struct McpReconnectAuthority {
    binding: McpServerBinding,
    workspace: Workspace,
    invalidation: Arc<McpInvalidationState>,
    cancellation: CancellationSignal,
}

struct ConnectionState {
    physical_failure: Option<String>,
    current: Option<Arc<McpConnectionGeneration>>,
    retiring: Option<BoxFuture<'static, Result<(), McpError>>>,
    next_generation: u64,
    closed: bool,
}

pub(crate) struct McpConnection {
    catalog: catalog::ConnectionCatalog,
    catalog_publication: std::sync::OnceLock<super::catalog_store::CatalogPublication>,
    #[cfg(test)]
    admission_pause: Mutex<Option<(bool, Arc<super::test_sync::ConnectOwnershipPause>)>>,
    #[cfg(test)]
    reconnect_ownership_pause: Mutex<Option<Arc<super::test_sync::ConnectOwnershipPause>>>,
    reconnect_retired: Arc<std::sync::atomic::AtomicBool>,
    server_id: McpServerId,
    reconnect: Option<McpReconnectAuthority>,
    state: tokio::sync::Mutex<ConnectionState>,
    facts: Mutex<VecDeque<McpConnectionFact>>,
    #[cfg(test)]
    probe_runtime: Mutex<Option<Arc<McpServerRuntime>>>,
}

impl std::fmt::Debug for McpConnection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpConnection")
            .field("server_id", &self.server_id)
            .field("reconnectable", &self.reconnect.is_some())
            .finish_non_exhaustive()
    }
}

impl McpConnection {
    pub(crate) fn lazy(
        server_id: McpServerId,
        binding: McpServerBinding,
        workspace: Workspace,
        invalidation: Arc<McpInvalidationState>,
        cancellation: CancellationSignal,
    ) -> Arc<Self> {
        Self::empty(
            server_id,
            Some(McpReconnectAuthority {
                binding,
                workspace,
                invalidation,
                cancellation,
            }),
        )
    }
    pub(crate) fn configure_catalog_store(
        &self,
        publication: super::catalog_store::CatalogPublication,
    ) {
        let _ = self.catalog_publication.set(publication);
    }

    pub(crate) fn catalog_publication(&self) -> Option<&super::catalog_store::CatalogPublication> {
        self.catalog_publication.get()
    }

    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) fn forget_cached_declarations(&self) {
        if let Some(publication) = self.catalog_publication.get() {
            publication.invalidate();
        }
    }

    pub(crate) fn fixed(runtime: Arc<McpServerRuntime>) -> Arc<Self> {
        let connection = Self::empty(runtime.server_id().clone(), None);
        connection.install_initial(runtime);
        connection
    }

    pub(crate) fn reconnectable(
        runtime: Arc<McpServerRuntime>,
        binding: McpServerBinding,
        workspace: Workspace,
        invalidation: Arc<McpInvalidationState>,
        cancellation: CancellationSignal,
    ) -> Arc<Self> {
        let connection = Self::empty(
            runtime.server_id().clone(),
            Some(McpReconnectAuthority {
                binding,
                workspace,
                invalidation,
                cancellation,
            }),
        );
        connection.install_initial(runtime);
        connection
    }

    fn empty(server_id: McpServerId, reconnect: Option<McpReconnectAuthority>) -> Arc<Self> {
        Arc::new(Self {
            catalog: catalog::ConnectionCatalog::default(),
            catalog_publication: std::sync::OnceLock::new(),
            #[cfg(test)]
            admission_pause: Mutex::new(None),
            #[cfg(test)]
            reconnect_ownership_pause: Mutex::new(None),
            reconnect_retired: Arc::default(),
            server_id,
            reconnect,
            state: tokio::sync::Mutex::new(ConnectionState {
                physical_failure: None,
                current: None,
                retiring: None,
                next_generation: 1,
                closed: false,
            }),
            facts: Mutex::new(VecDeque::new()),
            #[cfg(test)]
            probe_runtime: Mutex::new(None),
        })
    }

    fn install_initial(self: &Arc<Self>, runtime: Arc<McpServerRuntime>) {
        let _ = runtime.revoked.set(self.reconnect_retired.clone());
        let mut state = self
            .state
            .try_lock()
            .expect("a freshly constructed connection is unshared");
        let generation = state.next_generation;
        state.next_generation += 1;
        let protocol_version = runtime.protocol_version().to_string();
        #[cfg(test)]
        {
            *self.probe_runtime.lock().expect("MCP probe runtime lock") = Some(runtime.clone());
        }
        state.current = Some(Arc::new(McpConnectionGeneration {
            generation,
            runtime,
        }));
        drop(state);
        self.record(McpConnectionFact::Established {
            generation,
            protocol_version,
        });
    }

    pub(crate) async fn acquire(&self) -> Result<Arc<McpConnectionGeneration>, McpError> {
        self.acquire_owned(None).await
    }

    #[allow(clippy::too_many_lines)]
    pub(super) async fn acquire_owned(
        &self,
        cancellation: Option<&rustx_transcript::runtime::cancellation::ExecutionCancellation>,
    ) -> Result<Arc<McpConnectionGeneration>, McpError> {
        let mut state = match cancellation {
            Some(cancellation) => tokio::select! {
                biased;
                () = cancellation.cancelled() => return Err(McpError::Execution("MCP connection acquisition cancelled".into())),
                state = self.state.lock() => state,
            },
            None => self.state.lock().await,
        };
        if let Some(failure) = &state.physical_failure {
            return Err(McpError::PhysicalSettlement(failure.clone()));
        }
        if state.closed {
            return Err(McpError::Execution(format!(
                "the MCP connection to server '{}' is closed",
                self.server_id
            )));
        }
        if self
            .catalog_publication
            .get()
            .is_some_and(|owner| !owner.eligible())
        {
            return Err(McpError::Configuration("MCP definition changed".into()));
        }
        if let Some(current) = &state.current
            && let Some(reason) = current.runtime.unusable_reason()
        {
            self.record(McpConnectionFact::Lost {
                generation: current.generation,
                reason,
            });
            self.retire_current(&mut state);
        }
        if let Some(current) = &state.current {
            return Ok(current.clone());
        }
        let Some(reconnect) = &self.reconnect else {
            let reason = format!(
                "the MCP connection to server '{}' has no live transport and this connection \
                 does not own reconnection",
                self.server_id
            );
            self.record(McpConnectionFact::Unavailable {
                reason: reason.clone(),
            });
            return Err(McpError::Execution(reason));
        };
        #[cfg(test)]
        let pause = self.admission_pause.lock().unwrap().take();
        #[cfg(test)]
        if let Some((true, pause)) = &pause {
            pause.park().await;
        }
        if self
            .reconnect_retired
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(McpError::Configuration(format!(
                "source {} is retired; reconnect is disabled",
                self.server_id
            )));
        }
        #[cfg(test)]
        if let Some((false, pause)) = &pause {
            pause.park().await;
        }
        Self::close_retired(&mut state).await?;
        if reconnect.cancellation.is_cancelled() {
            let reason = format!(
                "MCP reconnection to server '{}' was refused: the connection owner is \
                 cancelled",
                self.server_id
            );
            self.record(McpConnectionFact::Unavailable {
                reason: reason.clone(),
            });
            return Err(McpError::Execution(reason));
        }
        // Exactly one connect attempt, owned by the dispatch that asked for
        // a transport. A reconnect makes previously frozen capability
        // knowledge stale — the replacement server may publish a different
        // catalog — so the shared invalidation epoch advances. That marks
        // knowledge as needing revalidation; it never erases the published
        // last-known-good capability generation, which stays authoritative
        // until a complete validated candidate commits.
        if state.next_generation > 1 {
            reconnect.invalidation.lock().advance(&self.server_id);
        }
        let connect_cancellation = reconnect.cancellation.child();
        let request = OwnedConnect::new(
            &self.server_id,
            &reconnect.binding,
            &reconnect.workspace,
            reconnect.invalidation.clone(),
            connect_cancellation.clone(),
        )
        .with_catalog_publication(self.catalog_publication.get().cloned());
        #[cfg(test)]
        let request =
            request.with_ownership_pause(self.reconnect_ownership_pause.lock().unwrap().clone());
        let mut connecting = Box::pin(McpServerRuntime::connect_owned(request));
        let connected = match cancellation {
            Some(cancellation) => tokio::select! {
                biased;
                () = cancellation.cancelled() => {
                    connect_cancellation.cancel();
                    match connecting.await {
                        Ok(runtime) => runtime.close().await.and(Err(McpError::Execution("MCP connection acquisition cancelled".into()))),
                        Err(error) => Err(error),
                    }
                }
                connected = &mut connecting => connected,
            },
            None => connecting.await,
        };
        match connected {
            Ok(runtime) => {
                let _ = runtime.revoked.set(self.reconnect_retired.clone());
                let generation = state.next_generation;
                state.next_generation += 1;
                let protocol_version = runtime.protocol_version().to_string();
                #[cfg(test)]
                {
                    *self.probe_runtime.lock().expect("MCP probe runtime lock") =
                        Some(runtime.clone());
                }
                let established = Arc::new(McpConnectionGeneration {
                    generation,
                    runtime,
                });
                state.current = Some(established.clone());
                drop(state);
                self.record(McpConnectionFact::Established {
                    generation,
                    protocol_version,
                });
                Ok(established)
            }
            Err(error) => {
                if let McpError::PhysicalSettlement(detail) = &error {
                    state.physical_failure = Some(detail.clone());
                }
                drop(state);
                let reason = error.to_string();
                self.record(McpConnectionFact::Unavailable {
                    reason: reason.clone(),
                });
                Err(error)
            }
        }
    }

    pub(crate) async fn close(&self) -> Vec<String> {
        if let Some(reconnect) = &self.reconnect {
            reconnect.cancellation.cancel();
        }
        let mut state = self.state.lock().await;
        state.closed = true;
        self.retire_current(&mut state);
        Self::close_retired(&mut state)
            .await
            .err()
            .map(|error| error.to_string())
            .into_iter()
            .collect()
    }

    pub(crate) fn activation_retired(&self) -> bool {
        self.reconnect_retired
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn retire_activation(&self) {
        self.reconnect_retired
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) fn pause_reconnect_admission(
        &self,
        before: bool,
        pause: Arc<super::test_sync::ConnectOwnershipPause>,
    ) {
        *self.admission_pause.lock().unwrap() = Some((before, pause));
    }

    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) fn pause_reconnect_ownership(
        &self,
        pause: Arc<super::test_sync::ConnectOwnershipPause>,
    ) {
        *self.reconnect_ownership_pause.lock().unwrap() = Some(pause);
    }

    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) async fn established_count(&self) -> u64 {
        self.state.lock().await.next_generation - 1
    }

    fn retire_current(&self, state: &mut ConnectionState) {
        if let Some(generation) = state.current.take()
            && self.reconnect.is_some()
        {
            state.retiring = Some(Box::pin(async move { generation.runtime.close().await }));
        }
    }

    async fn close_retired(state: &mut ConnectionState) -> Result<(), McpError> {
        if let Some(closing) = state.retiring.as_mut() {
            let result = closing.await;
            state.retiring = None;
            if let Err(error) = result {
                state.physical_failure = Some(match error {
                    McpError::PhysicalSettlement(detail) => detail,
                    other => other.to_string(),
                });
            }
        }
        match &state.physical_failure {
            Some(detail) => Err(McpError::PhysicalSettlement(detail.clone())),
            None => Ok(()),
        }
    }

    fn record(&self, fact: McpConnectionFact) {
        let mut facts = self.facts.lock().expect("MCP connection fact lock");
        if facts.len() == MAX_RETAINED_CONNECTION_FACTS {
            facts.pop_front();
        }
        facts.push_back(fact);
    }

    pub(crate) fn recent_diagnostic(&self) -> String {
        let facts = self.facts.lock().expect("MCP connection fact lock");
        facts
            .iter()
            .rev()
            .take(MAX_RENDERED_CONNECTION_FACTS)
            .rev()
            .map(|fact| match fact {
                McpConnectionFact::Established {
                    generation,
                    protocol_version,
                } => format!("generation {generation} established ({protocol_version})"),
                McpConnectionFact::Lost { generation, reason } => {
                    format!("generation {generation} lost: {reason}")
                }
                McpConnectionFact::Unavailable { reason } => {
                    format!("no replacement generation: {reason}")
                }
            })
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// The most recently established transport of this connection.
    ///
    /// Deterministic ownership/probe tests only: it is the stable identity
    /// of "the transport this connection last negotiated", independent of
    /// whether that transport is still authoritative, so a test can install
    /// a close probe on it and compare generations across publications.
    /// Production code never resolves a transport this way — it goes through
    /// [`McpConnection::acquire`], which arbitrates health.
    #[cfg(test)]
    pub(crate) fn published_runtime(&self) -> Option<Arc<McpServerRuntime>> {
        self.probe_runtime
            .lock()
            .expect("MCP probe runtime lock")
            .clone()
    }
}
