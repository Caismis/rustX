use super::bootstrap::bootstrap_live_projection;
use super::bootstrap::durable_projection;
use super::bootstrap::install_bootstrap_bridge;
use super::{
    Arc, AtomicBool, BTreeMap, ClientInner, ClientState, HostConstructionError, Mutex,
    NativePublicationProjection, PendingObservations, ProjectionWorker, PublicationGate,
    RootInteractionPublicationAuthority, ViewHost, ViewHostConfig,
};

impl ViewHost {
    /// Creates the host over one conversation runtime.
    ///
    /// # One conversation authority
    ///
    /// The conversation identity of the host *is*
    /// [`SessionDriver::conversation_id`](crate::runtime::driver::SessionDriver::conversation_id). The configuration carries
    /// no conversation id of its own, so the host's identity, the
    /// projection's conversation, and each checkpoint all name the
    /// conversation of the runtime it observes.
    ///
    /// # One host per runtime identity
    ///
    /// Construction claims the one-time session view binding of the
    /// conversation tool runtime and of the capability coordinator. A
    /// second construction over the same runtime is rejected with
    /// [`HostConstructionError::ViewAlreadyBound`] rather than
    /// silently installing a second projection sink.
    ///
    /// The binding lasts for the runtime identity's lifetime and is not
    /// released when the bound host is dropped: reconnect belongs to
    /// attachments. A reconnect obtains a fresh attachment identity.
    ///
    /// # Lifecycle
    ///
    /// A host binds **before** its conversation runtime is activated. The
    /// composition constructs the runtime, optionally binds this host, and
    /// then calls [`SessionDriver::activate`](crate::runtime::driver::SessionDriver::activate); binding after
    /// activation is refused with
    /// [`HostConstructionError::RuntimeAlreadyActivated`]. App Server residency
    /// keeps this host bound with zero clients; lower-level runtime-only
    /// compositions may intentionally omit a client projection.
    ///
    /// # Bootstrap linearization
    ///
    /// The runtime's `install_client_observation_bridge` claims both
    /// bindings, installs the observation queue and every subsystem seam and
    /// captures the bootstrap snapshot at one global cut, under the one
    /// coordinator lock and over an inert runtime. The projection then
    /// mirrors that snapshot as pure seed state — publishing nothing and
    /// allocating no cursor — so the initial state plus the live
    /// observation stream is exactly one complete projection, with no lost
    /// transition, no duplicate, and no synthetic event for state that
    /// already existed. If the handshake fails, the binding claim is
    /// released and the failure is reported typed; a failed construction
    /// never leaves a claimed-but-invalid binding.
    ///
    /// # Errors
    ///
    /// Returns [`HostConstructionError::ViewAlreadyBound`] when
    /// the runtime identity is already bound to a session view host,
    /// [`HostConstructionError::RuntimeAlreadyActivated`] when the runtime
    /// has already been activated, and
    /// [`HostConstructionError::ObservationBridgeAlreadyInstalled`] when a
    /// headless observation bridge already exists over the runtime, or
    /// [`HostConstructionError::Durable`] when native durable bootstrap fails.
    pub fn new(config: ViewHostConfig) -> Result<Self, HostConstructionError> {
        Self::construct(config, None)
    }

    pub(crate) fn new_for_activation(
        config: ViewHostConfig,
        activation: crate::runtime::identity::SubagentId,
    ) -> Result<Self, HostConstructionError> {
        Self::construct(config, Some(activation))
    }

    /// Creates a read-only session view host over a known conversation's
    /// durable store.
    ///
    /// This is the generic read-only conversation-attachment primitive over
    /// durable authorities. It does not construct a [`SessionDriver`](crate::runtime::driver::SessionDriver), install
    /// an observation bridge, claim a mailbox, or acquire an execution
    /// lifecycle. The store supplies the current Surface/transcript and the
    /// Event Journal is folded into the same ordinary session view
    /// projection used by a live host. No child-specific transcript payload
    /// or parent-side history is introduced.
    ///
    /// The attachment captures a single database read cut, then folds its
    /// finite Journal prefix. Concurrent writes cannot enter that seed or
    /// its decorations. No live event cursor is fabricated for inspection.
    ///
    /// # Errors
    ///
    /// Returns [`HostConstructionError::Durable`] when the durable
    /// conversation cannot provide a coherent current Surface, transcript,
    /// request-model, or Event Journal bootstrap.
    pub fn new_durable(
        store: &rustx_session::SessionReader,
    ) -> Result<Self, HostConstructionError> {
        let conversation_id = store.conversation_id().clone();
        let mut projection = durable_projection(store)?;
        projection.initialize_publication_view();

        let pending = Arc::new(PendingObservations::new());
        let inner = Arc::new(ClientInner {
            interaction_lifecycle: std::sync::OnceLock::new(),
            conversation_id,
            agent_id: crate::runtime::identity::AgentId::new(format!(
                "inspection:{}",
                store.conversation_id()
            )),
            runtime: None,
            inspection_capacity: Arc::new(tokio::sync::Semaphore::new(8)),
            read_store: store.presentation_reader(),
            store: Arc::new(store.clone()),
            read_only: true,
            state: Arc::new(Mutex::new(ClientState {
                projection,
                attachments: BTreeMap::new(),
                next_attachment_seq: 0,
            })),
            observation_preparation: Arc::new(Mutex::new(())),
            publication_gate: Arc::new(PublicationGate::default()),
            pending,
            worker_started: AtomicBool::new(false),
            worker: tokio::sync::Mutex::new(ProjectionWorker::default()),
            projection_read: Arc::new(tokio::sync::Mutex::new(None)),
            #[cfg(test)]
            publication_commit_hook: Mutex::new(None),
            #[cfg(test)]
            snapshot_read_hook: Mutex::new(None),
            #[cfg(test)]
            checkpoint_read_hook: Mutex::new(None),
            #[cfg(test)]
            checkpoint_page_admitted_hook: Mutex::new(None),
            #[cfg(test)]
            checkpoint_source_wait_hook: Mutex::new(None),
            #[cfg(test)]
            cancellation_receipt_hook: Mutex::new(None),
            #[cfg(test)]
            manual_compaction_response_gate: Mutex::new(None),
            #[cfg(test)]
            read_domain_hook: Arc::new(Mutex::new(None)),
            #[cfg(test)]
            worker_turns: Arc::new(tokio::sync::watch::channel(0).0),
        });
        Ok(Self { inner })
    }

    pub(super) fn construct(
        config: ViewHostConfig,
        activation: Option<crate::runtime::identity::SubagentId>,
    ) -> Result<Self, HostConstructionError> {
        let store = config.runtime.tool_runtime().durable_store();
        let pending = Arc::new(PendingObservations::new());
        let seed = install_bootstrap_bridge(&config.runtime, &pending)?;

        let mut projection = bootstrap_live_projection(&seed, store.as_ref());
        projection.set_effective_plugins(super::super::settings::EffectivePlugins::project(
            &config.runtime.native_extensions(),
        ));
        if config.runtime.model_is_frozen() {
            projection.set_settings_evidence(super::super::settings::SettingsEvidence::FrozenChild);
        }
        projection.bind_activation(activation);
        projection.initialize_publication_view();
        let inner = Arc::new(ClientInner {
            interaction_lifecycle: std::sync::OnceLock::new(),
            conversation_id: seed.conversation_id,
            agent_id: config.runtime.agent_id().clone(),
            runtime: Some(config.runtime),
            inspection_capacity: Arc::new(tokio::sync::Semaphore::new(8)),
            read_store: store.presentation_reader(),
            store: Arc::new(rustx_session::SessionReader::clone(&store)),
            read_only: false,
            state: Arc::new(Mutex::new(ClientState {
                projection,
                attachments: BTreeMap::new(),
                next_attachment_seq: 0,
            })),
            observation_preparation: Arc::new(Mutex::new(())),
            publication_gate: Arc::new(PublicationGate::default()),
            pending,
            worker_started: AtomicBool::new(false),
            worker: tokio::sync::Mutex::new(ProjectionWorker::default()),
            projection_read: Arc::new(tokio::sync::Mutex::new(None)),
            #[cfg(test)]
            publication_commit_hook: Mutex::new(None),
            #[cfg(test)]
            snapshot_read_hook: Mutex::new(None),
            #[cfg(test)]
            checkpoint_read_hook: Mutex::new(None),
            #[cfg(test)]
            checkpoint_page_admitted_hook: Mutex::new(None),
            #[cfg(test)]
            checkpoint_source_wait_hook: Mutex::new(None),
            #[cfg(test)]
            cancellation_receipt_hook: Mutex::new(None),
            #[cfg(test)]
            manual_compaction_response_gate: Mutex::new(None),
            #[cfg(test)]
            read_domain_hook: Arc::new(Mutex::new(None)),
            #[cfg(test)]
            worker_turns: Arc::new(tokio::sync::watch::channel(0).0),
        });
        if let Some(runtime) = inner.runtime.as_ref() {
            runtime.install_publication_projection(Arc::new(NativePublicationProjection {
                inner: Arc::downgrade(&inner),
            }));
            runtime.set_interaction_provider_available(true);
            runtime.install_interaction_publication_authority(Arc::new(
                RootInteractionPublicationAuthority {
                    inner: Arc::downgrade(&inner),
                },
            ));
        }
        inner.ensure_worker();
        Ok(Self { inner })
    }

    #[cfg(test)]
    pub(crate) fn with_probe(
        config: ViewHostConfig,
        probe: super::super::test_sync::ProjectionProbe,
    ) -> Result<Self, HostConstructionError> {
        let host = Self::new(config)?;
        host.inner
            .state
            .lock()
            .expect("host lock")
            .projection
            .install_probe(probe);
        Ok(host)
    }
}
