//! Publication-owned MCP runtime generations, execution leases, and the
//! coordinator's retirement registry.
//!
//! A *runtime resource generation* ([`McpRuntimeGeneration`]) is the
//! capability-publication owner of one stable MCP connection. It is distinct
//! from a *transport connection generation* (see `connection`), which the
//! connection replaces without touching published capability knowledge.
//!
//! ```text
//! published capability generation
//!   -> McpRuntimeGeneration          (retired on drop / explicit retire)
//!        -> McpRuntimeBinding        (non-owning; held by executors)
//!             -> McpRuntimeLease     (one per admitted execution)
//! retired + zero leases -> one close task -> physical settlement evidence
//!   -> McpRuntimeRetirementRegistry  (reaps only proven settlements)
//! ```
//!
//! Lease zero is the only close trigger, and a generation whose physical
//! settlement is unproven is never reaped: its terminal failure is retained
//! as evidence for the owning runtime drain.

use std::sync::{Arc, Mutex, Weak};

use crate::runtime::identity::McpServerId;
use crate::runtime::types::LifecycleAdmission;

use super::connection;

pub(crate) struct McpRuntimeRetirementRegistry {
    inner: Arc<McpRuntimeRetirementRegistryInner>,
}

pub(crate) type McpRetirementFailureCallback = Arc<dyn Fn(String) + Send + Sync>;

struct McpRuntimeRetirementRegistryInner {
    owners: Mutex<McpRuntimeOwners>,
    entries: Mutex<Vec<Arc<McpRuntimeGenerationInner>>>,
    failures: Mutex<Vec<(McpServerId, String)>>,
    failure_callback: Mutex<Option<McpRetirementFailureCallback>>,
}

#[derive(Default)]
struct McpRuntimeOwners {
    draining: bool,
    generations: Vec<Weak<McpRuntimeGenerationInner>>,
}

impl McpRuntimeRetirementRegistry {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(McpRuntimeRetirementRegistryInner {
                owners: Mutex::new(McpRuntimeOwners::default()),
                entries: Mutex::new(Vec::new()),
                failures: Mutex::new(Vec::new()),
                failure_callback: Mutex::new(None),
            }),
        })
    }

    fn track(&self, generation: &Arc<McpRuntimeGenerationInner>) {
        let draining = {
            let mut owners = self.inner.owners.lock().expect("MCP owners lock poisoned");
            owners.generations.retain(|owner| owner.strong_count() > 0);
            owners.generations.push(Arc::downgrade(generation));
            owners.draining
        };
        if draining {
            generation.retire();
        }
    }

    pub(crate) fn retire_all(&self) {
        let generations = {
            let mut owners = self.inner.owners.lock().expect("MCP owners lock poisoned");
            owners.draining = true;
            owners
                .generations
                .iter()
                .filter_map(Weak::upgrade)
                .collect::<Vec<_>>()
        };
        for generation in generations {
            generation.retire();
        }
    }

    pub(crate) fn install_failure_callback(&self, callback: &McpRetirementFailureCallback) {
        let existing = {
            let mut callback_slot = self
                .inner
                .failure_callback
                .lock()
                .expect("MCP retirement callback lock poisoned");
            *callback_slot = Some(callback.clone());
            self.inner
                .failures
                .lock()
                .expect("MCP retirement failure lock poisoned")
                .clone()
        };
        for (server_id, error) in existing {
            callback(format!("MCP server {server_id}: {error}"));
        }
    }

    fn register(&self, generation: Arc<McpRuntimeGenerationInner>) {
        let mut entries = self
            .inner
            .entries
            .lock()
            .expect("MCP retirement lock poisoned");
        if !entries.iter().any(|entry| Arc::ptr_eq(entry, &generation)) {
            entries.push(generation);
        }
    }

    pub(crate) fn record_failure(&self, server_id: &McpServerId, error: &str) {
        let callback = {
            let callback_slot = self
                .inner
                .failure_callback
                .lock()
                .expect("MCP retirement callback lock poisoned");
            let mut failures = self
                .inner
                .failures
                .lock()
                .expect("MCP retirement failure lock poisoned");
            let failure = (server_id.clone(), error.to_owned());
            if failures.contains(&failure) {
                None
            } else {
                failures.push(failure);
                callback_slot.clone()
            }
        };
        if let Some(callback) = callback {
            callback(format!("MCP server {server_id}: {error}"));
        }
    }

    fn failure_diagnostics(&self) -> Vec<String> {
        let mut failures = self
            .inner
            .failures
            .lock()
            .expect("MCP retirement failure lock poisoned")
            .clone();
        failures.sort();
        failures
            .into_iter()
            .map(|(server_id, error)| format!("MCP server {server_id}: {error}"))
            .collect()
    }

    fn snapshot(&self) -> Vec<Arc<McpRuntimeGenerationInner>> {
        self.inner
            .entries
            .lock()
            .expect("MCP retirement lock poisoned")
            .clone()
    }

    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) fn pending_count(&self) -> usize {
        self.inner
            .entries
            .lock()
            .expect("MCP retirement lock poisoned")
            .len()
    }

    fn reap(&self) {
        let mut entries = self
            .inner
            .entries
            .lock()
            .expect("MCP retirement lock poisoned");
        entries.retain(|entry| !entry.physical_settlement_proven());
    }

    pub(crate) async fn settle_ready(&self) -> Result<(), Vec<String>> {
        for generation in self.snapshot() {
            if generation.can_close() {
                generation.wait_close_attempt().await;
            }
        }
        self.reap();
        let failures = self.failure_diagnostics();
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures)
        }
    }

    pub(crate) async fn settle_all(&self) -> Vec<String> {
        for generation in self.snapshot() {
            generation.wait_close_attempt().await;
        }
        self.reap();
        self.failure_diagnostics()
    }
}

pub(crate) struct McpRuntimeGeneration {
    pub(crate) instructions: Option<Arc<str>>,
    inner: Arc<McpRuntimeGenerationInner>,
}

struct McpRuntimeGenerationInner {
    server_id: McpServerId,
    connection: Arc<connection::McpConnection>,
    retirement: Weak<McpRuntimeRetirementRegistryInner>,
    handle: tokio::runtime::Handle,
    lifecycle_admission: Mutex<Option<LifecycleAdmission>>,
    state: Mutex<McpRuntimeGenerationState>,
    close_finished: tokio::sync::Notify,
}

#[allow(clippy::struct_excessive_bools)]
struct McpRuntimeGenerationState {
    retired: bool,
    prefetch: Option<crate::runtime::CancellationSignal>,
    execution_leases: usize,
    close_started: bool,
    close_attempt_finished: bool,
    physical_settlement_proven: bool,
    terminal_failure: Option<String>,
}

#[derive(Clone)]
pub(crate) struct McpRuntimeBinding {
    pub(crate) instructions: Option<Arc<str>>,
    inner: Arc<McpRuntimeGenerationInner>,
}

pub(crate) struct McpRuntimeLease {
    inner: Arc<McpRuntimeGenerationInner>,
}

#[derive(Default)]
pub(crate) struct McpRuntimeLeaseSet {
    #[allow(dead_code)]
    leases: Vec<McpRuntimeLease>,
}

#[derive(Clone, Default)]
pub(crate) struct McpRuntimeLeaseAuthority {
    bindings: Arc<[McpRuntimeBinding]>,
}

impl McpRuntimeLeaseAuthority {
    pub(crate) fn for_server(&self, id: &McpServerId) -> Option<McpRuntimeBinding> {
        self.bindings
            .iter()
            .find(|binding| &binding.inner.server_id == id)
            .cloned()
    }

    pub(crate) fn empty() -> Self {
        Self::default()
    }

    pub(crate) fn from_generations_and_bindings(
        generations: &[McpRuntimeGeneration],
        bindings: impl Iterator<Item = McpRuntimeBinding>,
    ) -> Self {
        Self {
            bindings: generations
                .iter()
                .map(McpRuntimeGeneration::binding)
                .chain(bindings)
                .collect::<Vec<_>>()
                .into(),
        }
    }

    pub(crate) fn acquire(&self) -> Option<McpRuntimeLeaseSet> {
        let mut leases = Vec::with_capacity(self.bindings.len());
        for binding in self.bindings.iter() {
            leases.push(binding.acquire_lease()?);
        }
        Some(McpRuntimeLeaseSet { leases })
    }
}

impl std::fmt::Debug for McpRuntimeBinding {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpRuntimeBinding")
            .field("server_id", &self.inner.server_id)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for McpRuntimeGeneration {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpRuntimeGeneration")
            .field("server_id", &self.inner.server_id)
            .field("retired", &self.is_retired())
            .field("execution_leases", &self.execution_lease_count())
            .finish_non_exhaustive()
    }
}

impl McpRuntimeGeneration {
    pub(crate) fn from_connection(
        server_id: McpServerId,
        connection: Arc<connection::McpConnection>,
        lifecycle_admission: Option<LifecycleAdmission>,
        handle: tokio::runtime::Handle,
        retirement: &Arc<McpRuntimeRetirementRegistry>,
    ) -> Self {
        let generation = Self {
            instructions: None,
            inner: Arc::new(McpRuntimeGenerationInner {
                server_id,
                connection,
                retirement: Arc::downgrade(&retirement.inner),
                handle,
                lifecycle_admission: Mutex::new(
                    lifecycle_admission.map(LifecycleAdmission::into_resident_resource),
                ),
                state: Mutex::new(McpRuntimeGenerationState {
                    retired: false,
                    prefetch: None,
                    execution_leases: 0,
                    close_started: false,
                    close_attempt_finished: false,
                    physical_settlement_proven: false,
                    terminal_failure: None,
                }),
                close_finished: tokio::sync::Notify::new(),
            }),
        };
        retirement.track(&generation.inner);
        generation
    }

    pub(crate) fn server_id(&self) -> &McpServerId {
        &self.inner.server_id
    }

    pub(crate) fn connection(&self) -> &Arc<connection::McpConnection> {
        &self.inner.connection
    }

    pub(crate) fn binding(&self) -> McpRuntimeBinding {
        McpRuntimeBinding {
            instructions: self.instructions.clone(),
            inner: self.inner.clone(),
        }
    }

    pub(crate) fn retire(&self) {
        self.inner.retire();
    }

    pub(crate) async fn retire_and_close(self) -> Option<String> {
        self.retire();
        self.inner.wait_close_attempt().await;
        self.inner.terminal_failure()
    }

    fn is_retired(&self) -> bool {
        self.inner
            .state
            .lock()
            .expect("MCP generation lock poisoned")
            .retired
    }

    pub(crate) fn execution_lease_count(&self) -> usize {
        self.inner.execution_lease_count()
    }
}

impl McpRuntimeGenerationInner {
    fn retire(self: &Arc<Self>) {
        self.connection.retire_activation();
        let first_retirement = {
            let mut state = self.state.lock().expect("MCP generation lock poisoned");
            if state.retired {
                false
            } else {
                state.retired = true;
                if let Some(signal) = state.prefetch.take() {
                    signal.cancel();
                }
                true
            }
        };
        if first_retirement && let Some(retirement) = self.retirement.upgrade() {
            McpRuntimeRetirementRegistry { inner: retirement }.register(self.clone());
        }
        self.maybe_schedule_close();
    }
}

impl Drop for McpRuntimeGeneration {
    fn drop(&mut self) {
        self.retire();
    }
}

impl McpRuntimeBinding {
    /// Reserve at most one background discovery per published generation.
    pub(crate) fn begin_prefetch(
        &self,
    ) -> Option<(McpRuntimeLease, crate::runtime::ExecutionCancellation)> {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("MCP generation lock poisoned");
        if state.retired || state.prefetch.is_some() {
            return None;
        }
        let signal = crate::runtime::CancellationSignal::new();
        state.prefetch = Some(signal.clone());
        state.execution_leases += 1;
        Some((
            McpRuntimeLease {
                inner: self.inner.clone(),
            },
            crate::runtime::ExecutionCancellation::detached(
                signal,
                crate::runtime::types::CancellationReason::ParentCancelled,
            ),
        ))
    }

    pub(crate) fn acquire_lease(&self) -> Option<McpRuntimeLease> {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("MCP generation lock poisoned");
        if state.close_started || state.close_attempt_finished {
            return None;
        }
        state.execution_leases += 1;
        Some(McpRuntimeLease {
            inner: self.inner.clone(),
        })
    }

    pub(crate) fn connection(&self) -> &Arc<connection::McpConnection> {
        &self.inner.connection
    }
}

impl McpRuntimeLease {
    fn try_clone(&self) -> Option<Self> {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("MCP generation lock poisoned");
        if state.close_started || state.close_attempt_finished {
            return None;
        }
        state.execution_leases += 1;
        Some(Self {
            inner: self.inner.clone(),
        })
    }
}

impl Drop for McpRuntimeLease {
    fn drop(&mut self) {
        {
            let mut state = self
                .inner
                .state
                .lock()
                .expect("MCP generation lock poisoned");
            state.execution_leases = state
                .execution_leases
                .checked_sub(1)
                .expect("MCP execution lease count underflow");
        }
        self.inner.maybe_schedule_close();
    }
}

impl McpRuntimeLeaseSet {
    pub(crate) fn try_clone(&self) -> Option<Self> {
        let mut leases = Vec::with_capacity(self.leases.len());
        for lease in &self.leases {
            leases.push(lease.try_clone()?);
        }
        Some(Self { leases })
    }

    /// Whether one of these leases resolves to the given published
    /// transport (deterministic ownership tests only).
    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) fn contains_runtime(&self, runtime: &Arc<super::McpServerRuntime>) -> bool {
        self.leases.iter().any(|lease| {
            lease
                .inner
                .connection
                .published_runtime()
                .is_some_and(|published| Arc::ptr_eq(&published, runtime))
        })
    }
}

impl McpRuntimeGenerationInner {
    fn execution_lease_count(&self) -> usize {
        self.state
            .lock()
            .expect("MCP generation lock poisoned")
            .execution_leases
    }

    fn can_close(&self) -> bool {
        let state = self.state.lock().expect("MCP generation lock poisoned");
        state.retired && state.execution_leases == 0
    }

    fn close_attempt_finished(&self) -> bool {
        self.state
            .lock()
            .expect("MCP generation lock poisoned")
            .close_attempt_finished
    }

    fn physical_settlement_proven(&self) -> bool {
        self.state
            .lock()
            .expect("MCP generation lock poisoned")
            .physical_settlement_proven
    }

    fn terminal_failure(&self) -> Option<String> {
        self.state
            .lock()
            .expect("MCP generation lock poisoned")
            .terminal_failure
            .clone()
    }

    fn maybe_schedule_close(self: &Arc<Self>) {
        let admission = {
            let mut state = self.state.lock().expect("MCP generation lock poisoned");
            if !state.retired || state.execution_leases != 0 || state.close_started {
                return;
            }
            state.close_started = true;
            self.lifecycle_admission
                .lock()
                .expect("MCP lifecycle admission lock poisoned")
                .take()
        };
        let inner = self.clone();
        self.handle.spawn(async move {
            let failures = inner.connection.close().await;
            let failure = if failures.is_empty() {
                None
            } else {
                Some(failures.join("; "))
            };
            {
                let mut state = inner.state.lock().expect("MCP generation lock poisoned");
                state.physical_settlement_proven = failure.is_none();
                state.terminal_failure.clone_from(&failure);
            }
            if let Some(retirement) = inner.retirement.upgrade() {
                let registry = McpRuntimeRetirementRegistry { inner: retirement };
                if let Some(failure) = failure {
                    // This hook is intentionally after McpServerRuntime::close
                    // returned and before the registry/callback publication.
                    // The completion signal below must remain later than this
                    // entire terminal-outcome publication sequence.
                    #[cfg(test)]
                    if let Some(runtime) = inner.connection.published_runtime() {
                        runtime.wait_before_retirement_failure_publication().await;
                    }
                    registry.record_failure(&inner.server_id, &failure);
                }
                registry.reap();
            }
            drop(admission);
            {
                let mut state = inner.state.lock().expect("MCP generation lock poisoned");
                // `close_attempt_finished` is deliberately the last
                // publication. `wait_close_attempt` therefore cannot observe
                // completion before the complete terminal outcome is visible.
                state.close_attempt_finished = true;
            }
            inner.close_finished.notify_waiters();
        });
    }

    /// Waits for the complete terminal outcome publication. The close task
    /// sets `close_attempt_finished` only after generation state, retirement
    /// failure evidence, callback fencing, and lifecycle-admission release
    /// have all completed; this is stronger than merely waiting for the
    /// underlying `close()` future to return.
    async fn wait_close_attempt(&self) {
        loop {
            // The waiter must join the list *before* the flag is read.
            // `Notify::notified()` does not register until it is polled or
            // explicitly enabled, and `notify_waiters` stores no permit, so
            // creating the future and only then checking leaves a window in
            // which the notification reaches nobody and this call waits
            // forever.
            let notified = self.close_finished.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.close_attempt_finished() {
                return;
            }
            notified.await;
        }
    }
}
