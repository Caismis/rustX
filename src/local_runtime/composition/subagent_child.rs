use super::super::config::CurrentRuntimeConfigError;
use super::LocalConversationCore;
use super::LocalRuntimeDependencies;
use super::LocalRuntimeError;
use super::runtimes::LocalConversationRuntime;
use crate::capabilities::AgentActivation;
use crate::capabilities::CapabilityCoordinator;
use crate::capabilities::CapabilityCoordinatorConfig;
use crate::durable::ConversationStoreBinding;
use crate::durable::SqliteConversationStore;
use crate::model::session::SessionModelState;
use crate::runtime::conversation_runtime::ConversationContextConfig;
use crate::runtime::conversation_runtime::ConversationRuntime;
use crate::runtime::conversation_runtime::RuntimeConversationConfig;
use crate::runtime::interaction::InteractionRoute;
use crate::runtime::resources::RuntimeResourceSnapshot;
use crate::runtime::subagent::{
    ResolvedSubagentTool, child_conversation_allocation_path, session_store_path,
};
use crate::runtime::workflow::{WorkflowChildTerminal, WorkflowOutputLatch};
use crate::runtime_client::host::RuntimeClientHost;
use crate::runtime_client::host::RuntimeClientHostConfig;
use crate::skills::SkillDiscoveryConfig;
use crate::tools::environment::ToolEnvironment;
use crate::tools::executor::ToolRegistry;
use crate::tools::runtime::ConversationToolRuntime;
use crate::tools::types::ToolDefinition;
use std::sync::Arc;

pub(crate) fn configured_child_environment(
    entries: Vec<(String, String)>,
) -> Result<ToolEnvironment, CurrentRuntimeConfigError> {
    ToolEnvironment::from_configured(entries).map_err(CurrentRuntimeConfigError::Environment)
}

/// The cancellable-owned-work guard of one child preparation (Issue #145).
///
/// External capability composition is no longer a cheap synchronous
/// prelude: it may start an MCP process, negotiate a protocol, list a
/// catalog, and materialize the fingerprint-keyed uv environment of a
/// managed Python tool package (Issue #174). Two authorities must therefore
/// be able to end it *before* the child ever reaches semantic work:
///
/// ```text
/// attempt-derived cancellation   the spawn attempt that owns this child
/// parent control-channel EOF     the parent process disappeared
/// ```
///
/// Both converge on the ONE preparation cancellation signal this guard
/// owns — parent loss *is* a physical cancellation authority, not merely a
/// reason to drop a waiter — and every preparatory supervised process unit
/// of the child observes that signal, so either authority physically
/// cancels the in-flight preparation work.
pub(crate) struct ChildPreparation {
    cancellation: crate::runtime::cancellation::CancellationSignal,
    parent_lost: Option<crate::local_runtime::dispatcher::ChildControlHandle>,
    pub(crate) execution_scope:
        Option<crate::local_runtime::session_runtime_manager::SessionExecutionScope>,
    pub(crate) job_client: Option<crate::runtime::subagent::ipc::jobs::Client>,
    capability: std::sync::Mutex<Option<CapabilityCoordinator>>,
}

impl ChildPreparation {
    pub(crate) fn new(
        cancellation: crate::runtime::cancellation::CancellationSignal,
        parent_lost: crate::local_runtime::dispatcher::ChildControlHandle,
    ) -> Self {
        Self {
            cancellation,
            parent_lost: Some(parent_lost),
            capability: std::sync::Mutex::new(None),
            execution_scope: None,
            job_client: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn detached() -> Self {
        Self {
            cancellation: crate::runtime::cancellation::CancellationSignal::new(),
            parent_lost: None,
            capability: std::sync::Mutex::new(None),
            execution_scope: None,
            job_client: None,
        }
    }

    fn retain_capability(&self, capability: CapabilityCoordinator) {
        let mut owner = self
            .capability
            .lock()
            .expect("child preparation owner lock");
        assert!(
            owner.is_none(),
            "one capability owner per child preparation"
        );
        *owner = Some(capability);
    }

    pub(crate) async fn settle(&self) -> Result<(), Vec<String>> {
        self.cancellation.cancel();
        let capability = self
            .capability
            .lock()
            .expect("child preparation owner lock")
            .clone();
        match capability {
            Some(capability) => {
                capability.cancel_conversation_preparation();
                capability.drain_conversation_owned().await
            }
            None => Ok(()),
        }
    }

    pub(crate) fn cancellation(&self) -> crate::runtime::cancellation::CancellationSignal {
        self.cancellation.clone()
    }

    pub(crate) fn is_settled(&self) -> bool {
        self.cancellation.is_cancelled()
            || self
                .parent_lost
                .as_ref()
                .is_some_and(crate::local_runtime::dispatcher::ChildControlHandle::parent_lost)
    }

    /// Runs one preparation step under both settlement authorities.
    ///
    /// The step is built with [`ChildPreparation::cancellation`]: it is
    /// cancellation-aware owned work that physically settles its
    /// preparatory supervised units before it returns. A settlement
    /// authority that wins therefore does **not** merely drop the step
    /// future — dropping a waiter never settles physical work — it fires
    /// the cancellation (parent loss first cancels the signal) and then
    /// awaits the step, so no MCP process, runtime probe, or uv build
    /// outlives a settled preparation. If the cancellation is observed
    /// *during* the step's final unguarded stretch, the step may still
    /// complete: the caller checks [`ChildPreparation::is_settled`] before
    /// publishing anything derived from it.
    pub(crate) async fn guard<T, F>(
        &self,
        step: F,
    ) -> Result<T, crate::capabilities::CapabilityPreparationError>
    where
        F: std::future::Future<Output = Result<T, crate::capabilities::CapabilityPreparationError>>,
    {
        let parent_lost = async {
            match &self.parent_lost {
                Some(handle) => handle.parent_lost_signal().await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(step);
        tokio::select! {
            biased;
            () = self.cancellation.cancelled() => {
                // Await the step's physical settlement: the step observes
                // this same signal and settles its preparatory units
                // before returning.
                let _ = step.await;
                Err(
                    crate::capabilities::CapabilityPreparationError::PreparationSettled(
                        "the spawn attempt cancelled this child before it was owned".to_owned(),
                    ),
                )
            },
            () = parent_lost => {
                // Parent control-channel loss is a physical cancellation
                // authority: fire the one preparation signal so every
                // preparatory unit is cancelled, then await the step's
                // settlement.
                self.cancellation.cancel();
                let _ = step.await;
                Err(
                    crate::capabilities::CapabilityPreparationError::PreparationSettled(
                        "the parent runtime disappeared while this child was still composing"
                            .to_owned(),
                    ),
                )
            },
            outcome = &mut step => outcome,
        }
    }
}

/// The controllable external-preparation seam of the Issue #145
/// regression tests (test builds only; in every other build the two entry
/// points below are inert and the environment variable is read by
/// nothing).
///
/// When armed, the child composition parks **inside the guarded external
/// preparation step** over a test-owned Unix socket: it announces the
/// exact boundary (`entered-external-preparation`) and then resolves
/// either by the test's `release` line or by the preparation cancellation
/// — exactly the contract of a well-behaved external preparation step (an
/// MCP connect, a uv build). The release arm is deliberately biased ahead
/// of the cancellation arm, so a test can drive the dangerous ordering —
/// cancellation committed, *then* the external step completes — and prove
/// the surrounding settlement checks make `Ready` impossible anyway.
#[cfg(test)]
const TEST_PREPARATION_GATE_ENV: &str = "RUSTX_ISSUE145_PREPARATION_GATE";

/// An in-process registration of the test preparation gate for ONE
/// specific child runtime root. In-process tests (which cannot arm a
/// process-global environment variable without poisoning concurrent
/// tests) register the gate for the exact child they compose, and gain
/// direct observability of the exact preparation cancellation signal the
/// gated step runs under — the proof handle of the Issue #145 local
/// race: Cancel consumed (signal set), then the step completes.
#[cfg(test)]
pub(crate) struct TestPreparationGate {
    hold_cancelled: bool,
    entered: tokio::sync::watch::Sender<bool>,
    release: tokio::sync::watch::Sender<bool>,
    cancellation: std::sync::Mutex<Option<crate::runtime::cancellation::CancellationSignal>>,
}

#[cfg(test)]
static TEST_PREPARATION_GATES: std::sync::Mutex<
    Vec<(std::path::PathBuf, std::sync::Weak<TestPreparationGate>)>,
> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
pub(crate) fn arm_test_preparation_gate(
    runtime_root: &std::path::Path,
) -> std::sync::Arc<TestPreparationGate> {
    arm_preparation_gate(runtime_root, false)
}

#[cfg(test)]
pub(crate) fn arm_test_preparation_drain_gate(
    runtime_root: &std::path::Path,
) -> std::sync::Arc<TestPreparationGate> {
    arm_preparation_gate(runtime_root, true)
}

#[cfg(test)]
fn arm_preparation_gate(
    runtime_root: &std::path::Path,
    hold_cancelled: bool,
) -> std::sync::Arc<TestPreparationGate> {
    let (entered, _) = tokio::sync::watch::channel(false);
    let (release, _) = tokio::sync::watch::channel(false);
    let gate = std::sync::Arc::new(TestPreparationGate {
        hold_cancelled,
        entered,
        release,
        cancellation: std::sync::Mutex::new(None),
    });
    let mut gates = TEST_PREPARATION_GATES.lock().expect("gate registry");
    gates.retain(|(root, weak)| weak.strong_count() > 0 && root != runtime_root);
    gates.push((runtime_root.to_path_buf(), std::sync::Arc::downgrade(&gate)));
    gate
}

#[cfg(test)]
fn registered_preparation_gate(
    runtime_root: &std::path::Path,
) -> Option<std::sync::Arc<TestPreparationGate>> {
    TEST_PREPARATION_GATES
        .lock()
        .expect("gate registry")
        .iter()
        .find_map(|(root, weak)| (root == runtime_root).then(|| weak.upgrade()).flatten())
}

#[cfg(test)]
impl TestPreparationGate {
    pub(crate) async fn entered(&self) {
        let mut entered = self.entered.subscribe();
        while !*entered.borrow_and_update() {
            entered.changed().await.expect("the gate outlives the step");
        }
    }

    /// The exact preparation cancellation signal the gated step runs
    /// under; valid once [`Self::entered`] resolved (the step captures its
    /// authority before announcing its entry).
    pub(crate) fn cancellation(&self) -> crate::runtime::cancellation::CancellationSignal {
        self.cancellation
            .lock()
            .expect("gate cancellation")
            .clone()
            .expect("the step captured its cancellation authority before entering")
    }

    /// Releases the gated step to completion (idempotent).
    ///
    /// `send_replace`, not `send`: a `watch` send drops the value when no
    /// receiver is currently subscribed, and a lost release would park the
    /// gated step forever.
    pub(crate) fn release(&self) {
        self.release.send_replace(true);
    }

    /// The gated step itself: announces the boundary, then resolves by
    /// release or cancellation — biased towards completion, exactly like
    /// the socket seam, so a settled authority still loses to a released
    /// step and the surrounding settlement checks are what must hold.
    async fn run(
        &self,
        cancellation: &crate::runtime::cancellation::CancellationSignal,
    ) -> Result<(), crate::capabilities::CapabilityPreparationError> {
        *self.cancellation.lock().expect("gate cancellation") = Some(cancellation.clone());
        // Subscribe BEFORE announcing the entry so a release can never be
        // missed once `entered` resolved, and `send_replace` the entry
        // itself: a `watch` send drops the value when the test has not
        // subscribed yet, which would park its `entered` wait forever.
        let mut release = self.release.subscribe();
        self.entered.send_replace(true);
        tokio::select! {
            biased;
            released = release.changed() => match released {
                Ok(()) => Ok(()),
                Err(error) => Err(
                    crate::capabilities::CapabilityPreparationError::PreparationSettled(format!(
                        "the test preparation gate closed without a release: {error}"
                    )),
                ),
            },
            () = cancellation.cancelled(), if !self.hold_cancelled => Err(
                crate::capabilities::CapabilityPreparationError::PreparationSettled(
                    "the preparation cancellation settled the gated external step".to_owned(),
                ),
            ),
        }
    }
}

#[cfg(test)]
fn preparation_gate_armed(runtime_root: &std::path::Path) -> bool {
    registered_preparation_gate(runtime_root).is_some()
        || std::env::var_os(TEST_PREPARATION_GATE_ENV).is_some()
}

#[cfg(not(test))]
const fn preparation_gate_armed(_runtime_root: &std::path::Path) -> bool {
    false
}

#[cfg(test)]
async fn run_preparation_gate_if_armed(
    runtime_root: &std::path::Path,
    cancellation: &crate::runtime::cancellation::CancellationSignal,
) -> Result<(), crate::capabilities::CapabilityPreparationError> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    if let Some(gate) = registered_preparation_gate(runtime_root) {
        return gate.run(cancellation).await;
    }
    let Some(path) = std::env::var_os(TEST_PREPARATION_GATE_ENV) else {
        return Ok(());
    };
    let stream = tokio::net::UnixStream::connect(path)
        .await
        .map_err(|error| {
            crate::capabilities::CapabilityPreparationError::PreparationSettled(format!(
                "the test preparation gate is unreachable: {error}"
            ))
        })?;
    let (read, mut write) = stream.into_split();
    write
        .write_all(b"entered-external-preparation\n")
        .await
        .map_err(|error| {
            crate::capabilities::CapabilityPreparationError::PreparationSettled(format!(
                "the test preparation gate announcement failed: {error}"
            ))
        })?;
    let mut lines = tokio::io::BufReader::new(read).lines();
    tokio::select! {
        biased;
        line = lines.next_line() => match line {
            Ok(Some(line)) if line == "release" => Ok(()),
            other => Err(
                crate::capabilities::CapabilityPreparationError::PreparationSettled(format!(
                    "the test preparation gate closed without a release: {other:?}"
                )),
            ),
        },
        () = cancellation.cancelled() => Err(
            crate::capabilities::CapabilityPreparationError::PreparationSettled(
                "the preparation cancellation settled the gated external step".to_owned(),
            ),
        ),
    }
}

#[cfg(not(test))]
#[allow(clippy::unused_async)]
async fn run_preparation_gate_if_armed(
    _runtime_root: &std::path::Path,
    _cancellation: &crate::runtime::cancellation::CancellationSignal,
) -> Result<(), crate::capabilities::CapabilityPreparationError> {
    Ok(())
}

fn frozen_skills(
    spec: &crate::runtime::subagent::ipc::SubagentChildSpec,
) -> crate::skills::SkillSnapshot {
    crate::skills::SkillSnapshot::from_frozen(
        spec.resolved
            .skills
            .iter()
            .map(|skill| {
                (
                    skill.catalog_entry.clone(),
                    skill.binding.clone(),
                    skill.provenance.clone(),
                )
            })
            .collect(),
        spec.resolved.skill_roots.clone(),
    )
}

fn selected_capability_plan(
    spec: &crate::runtime::subagent::ipc::SubagentChildSpec,
) -> crate::capabilities::SelectedCapabilityPlan {
    use crate::runtime::subagent::ResolvedSubagentTool;
    let mut plan = crate::capabilities::SelectedCapabilityPlan {
        terminal: spec.resolved.selection.terminal,
        resource_sources: spec.resolved.resource_sources.clone(),
        routes: spec.resolved.selection.routes.clone(),
        ..Default::default()
    };
    for tool in &spec.resolved.tools {
        match tool {
            ResolvedSubagentTool::Builtin { .. } => {}
            ResolvedSubagentTool::Source {
                source_id,
                definition,
                identity,
                ..
            } => plan
                .source_tools
                .push(crate::capabilities::SelectedSourceTool {
                    source_id: source_id.clone(),
                    raw_name: definition.source_local_name().to_owned(),
                    exposed_name: definition.name.clone(),
                    identity: identity.clone(),
                }),
        }
    }
    plan
}

fn subagent_child_registry(
    resolved: &crate::runtime::subagent::ResolvedSubagentSpec,
    runtime: &ConversationToolRuntime,
) -> Result<ToolRegistry, LocalRuntimeError> {
    let builtin: Vec<ToolDefinition> = resolved
        .tools
        .iter()
        .filter(|tool| matches!(tool, ResolvedSubagentTool::Builtin { .. }))
        .map(|tool| tool.definition().clone())
        .collect();
    let mut registry = ToolRegistry::new();
    let native_error = |error| LocalRuntimeError::NativeTools {
        detail: format!("{error:?}"),
    };
    crate::tools::native::register_subagent_child_tools(
        &mut registry,
        &builtin,
        resolved.selection.terminal,
    )
    .map_err(native_error)?;
    if resolved.selection.terminal == crate::tools::types::TerminalPolicy::Background {
        for job in crate::tools::native::jobs::registrations(runtime.background()) {
            registry
                .register_registration(job.into_tool_registration())
                .map_err(native_error)?;
        }
    }
    Ok(registry)
}

impl LocalConversationCore {
    /// Composes the **subagent child** core from its typed startup
    /// specification (Issue #60).
    ///
    /// This is the same semantic stack as [`LocalConversationCore::compose`]
    /// — the real `ConversationRuntime`, Agent Loop, Context Assembly, Tool
    /// Plane, and `ModelAdapter` — with the child-specific composition
    /// differences made explicit and deny-by-construction:
    ///
    /// - the startup input is the typed [`SubagentChildSpec`], never a
    ///   current runtime configuration file: the child never opens
    ///   `rustx.toml` and never looks its own agent name up;
    /// - the base tool registry is exactly the Builtin capability set the
    ///   parent's resolution froze, registered through
    ///   [`register_subagent_child_tools`], plus the child's own Job controls
    ///   for reachable Bash. Recursive `subagent` is structurally
    ///   unregistrable, while `ask_user_question` is materialized only when the frozen
    ///   definition explicitly selected it;
    /// - the capability plane prepares only frozen selected requirements:
    ///   no Skill discovery or package copying, and no unrelated dependencies
    ///   or external sources. Declared Python/Node dependencies use the same
    ///   supervised environment owner as ordinary capability preparation;
    /// - the Skill catalog is exactly the parent-resolved allowlist, handed
    ///   over by value, with progressive disclosure preserved: only catalog
    ///   metadata is frozen, never a `SKILL.md` body;
    /// - project instructions are exactly the parent-frozen chain. The
    ///   child performs **no** ancestor discovery of its own, which is what
    ///   makes the boundary correct once a child's filesystem ancestry can
    ///   differ from the parent workspace;
    /// - the definition's instruction document, composed with the
    ///   runtime-owned terminal-mode-aware final-report rule (Issue #192),
    ///   is the immutable `AgentProfile` System authority and canonical
    ///   history starts empty;
    /// - the child uses its own Conversation in the shared Session store.
    ///   Its physical root remains disposable execution state.
    ///
    /// The caller (the child driver) still owns activation: the returned
    /// core is inert until `into_subagent_child_with_route` or `into_headless`.
    ///
    /// # Errors
    ///
    /// Returns the first composition failure, exactly like the ordinary
    /// composition path.
    #[allow(clippy::too_many_lines)]
    pub(crate) async fn compose_subagent_child(
        spec: &crate::runtime::subagent::ipc::SubagentChildSpec,
        dependencies: &LocalRuntimeDependencies,
        preparation: &ChildPreparation,
    ) -> Result<Self, LocalRuntimeError> {
        Box::pin(async move {
            let runtime_root = spec
                .runtime_root()
                .map_err(|e| LocalRuntimeError::ToolRuntime {
                    detail: e.to_string(),
                })?;
            let lifecycle = Arc::new(
                crate::runtime::local_storage::ProductRoot::existing(&spec.product_root)
                    .and_then(|root| {
                        crate::runtime::local_storage::ConversationAccess::existing(
                            &root,
                            &child_conversation_allocation_path(
                                root.root(),
                                &spec.session_id,
                                &spec.child_conversation_id,
                            ),
                        )
                    })
                    .map_err(|e| LocalRuntimeError::ToolRuntime {
                        detail: e.to_string(),
                    })?,
            );
            let execution_lease =
                lifecycle
                    .execution_lease()
                    .map_err(|error| LocalRuntimeError::ToolRuntime {
                        detail: error.to_string(),
                    })?;
            lifecycle
                .confined(&runtime_root)
                .map_err(|e| LocalRuntimeError::ToolRuntime {
                    detail: e.to_string(),
                })?;
            let captured_credentials = crate::credentials::CredentialSnapshot::capture();
            let credentials = dependencies
                .credentials
                .as_deref()
                .unwrap_or(&captured_credentials);
            let model = SessionModelState::frozen(&spec.resolved.model, credentials)?;

            let base_environment = configured_child_environment(spec.resolved.environment.clone())
                .map_err(LocalRuntimeError::RuntimeConfig)?;
            let mut runtime_config = crate::tools::runtime::ConversationRuntimeConfig::new(
                &spec.workspace,
                child_conversation_allocation_path(
                    lifecycle.root(),
                    &spec.session_id,
                    &spec.child_conversation_id,
                ),
            )
            .with_extensions(spec.resolved.extensions.clone());
            let durable_store_path = lifecycle
                .confined(&session_store_path(lifecycle.root(), &spec.session_id))
                .map_err(|e| LocalRuntimeError::ToolRuntime {
                    detail: e.to_string(),
                })?;
            runtime_config.session_artifacts_dir = Some(
                crate::tools::artifacts::ArtifactStore::session_root(&durable_store_path),
            );
            runtime_config.lifecycle = Some(lifecycle);
            runtime_config.environment = Some(base_environment.clone());
            runtime_config.execution_scope = preparation.execution_scope.clone();
            let durable_store = Arc::new(
                SqliteConversationStore::open(
                    spec.child_conversation_id.clone(),
                    &durable_store_path,
                )
                .map_err(|error| LocalRuntimeError::ToolRuntime {
                    detail: format!(
                        "open child durable conversation store {}: {error}",
                        durable_store_path.display()
                    ),
                })?
                .with_lifecycle(runtime_config.lifecycle.as_ref().unwrap().clone()),
            );
            runtime_config.durable_binding = Some(ConversationStoreBinding::new(durable_store));
            let mut tool_runtime = ConversationToolRuntime::from_config(
                spec.child_conversation_id.clone(),
                runtime_config,
            )
            .map_err(|error| LocalRuntimeError::ToolRuntime {
                detail: format!("{error:?}"),
            })?;

            if !spec.resolved.selection.hooks.is_empty() {
                let client = preparation.job_client.as_ref().ok_or_else(|| {
                    LocalRuntimeError::ToolRuntime {
                        detail: "child hook channel unavailable".into(),
                    }
                })?;
                let mut policy = crate::local_runtime::config::CurrentRuntimeConfig::defaults(None);
                client.configure_hooks(&mut policy);
                let mut hooks = crate::runtime::hooks::lifecycle::LifecycleHooks::new(
                    Arc::new(policy),
                    crate::credentials::CredentialSnapshot::default(),
                    None,
                    spec.workspace.clone(),
                );
                hooks.parent = Some(client.clone());
                tool_runtime.hooks = Some(Arc::new(hooks));
            }
            if let Some(client) = &preparation.job_client
                && spec.has_bash()
            {
                tool_runtime
                    .background()
                    .install_child_job_client(client.clone());
            }
            tool_runtime.uploads = Some(Arc::new(
                super::super::session::uploads::SessionUploadResolver::for_session(
                    &spec.product_root,
                    spec.session_id.clone(),
                ),
            ));

            // 7. Definitions and authorization are frozen; resource bytes remain
            // ordinary live Tool inputs in the shared host filesystem.
            let skills = frozen_skills(spec);

            let base_registry = subagent_child_registry(&spec.resolved, &tool_runtime)?;

            // 9. The capability plane sees exactly the frozen selected MCP
            // server bindings — never a configured set the child could widen.
            // Managed Python packages cross as ordinary frozen MCP bindings
            // (Issue #174); the child never opens Python store state itself.
            let plan = selected_capability_plan(spec);
            let mut mcp_servers: crate::tools::mcp::McpServerBindings = spec
                .resolved
                .materialization
                .sources
                .iter()
                .map(|(source, binding)| {
                    (crate::tools::mcp::source_server_id(source), binding.clone())
                })
                .collect();
            for binding in mcp_servers.values_mut() {
                binding.credentials.capture_from(credentials);
                if matches!(
                    binding.credentials.auth,
                    Some(
                        crate::mcp_oauth::McpAuth::Oauth { .. }
                            | crate::mcp_oauth::McpAuth::StoredBearer { .. }
                    )
                ) {
                    binding
                        .credentials
                        .oauth_home
                        .clone_from(&spec.mcp_oauth_home);
                }
            }
            let capability = CapabilityCoordinator::new(CapabilityCoordinatorConfig {
                source_demand: crate::capabilities::source::ToolSourceDemand::default(),
                conversation_id: tool_runtime.conversation_id().clone(),
                workspace: tool_runtime.workspace().clone(),
                base_tool_registry: Arc::new(base_registry),
                extension_tools: tool_runtime.extension_tool_plane_for(&spec.resolved.extensions),
                agent_activation: AgentActivation {
                    profile: crate::local_runtime::config::AgentProfileDocument {
                        tools: spec.resolved.selection.tools.clone(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                skill_discovery: SkillDiscoveryConfig::default(),
                mcp_servers,
                base_environment,
                environment_store_root: spec
                    .product_root
                    .join("environments")
                    .join(spec.child_conversation_id.as_str()),
            })
            .map_err(|error| LocalRuntimeError::Capability {
                detail: format!("{error:?}"),
            })?;
            preparation.retain_capability(capability.clone());
            let candidate = if plan.is_empty() && !preparation_gate_armed(&runtime_root) {
                capability
                    .prepare_selected_candidate(&plan, &preparation.cancellation())
                    .await
                    .map_err(|error| LocalRuntimeError::Capability {
                        detail: format!("{error:?}"),
                    })?
            } else {
                let cancellation = preparation.cancellation();
                let step = async {
                    run_preparation_gate_if_armed(&runtime_root, &cancellation).await?;
                    let candidate = capability
                        .prepare_selected_candidate(&plan, &cancellation)
                        .await?;
                    Ok(candidate)
                };
                match preparation.guard(step).await {
                    Ok(candidate) => {
                        if preparation.is_settled() {
                            candidate.retire_uncommitted().await;
                            capability.cancel_conversation_preparation();
                            return Err(LocalRuntimeError::Capability {
                                detail: format!(
                                "{:?}",
                                crate::capabilities::CapabilityPreparationError::PreparationSettled(
                                    "a settlement authority won before the candidate completed"
                                        .to_owned(),
                                )
                            ),
                            });
                        }
                        candidate
                    }
                    Err(error) => {
                        // Settlement fires the one preparation cancellation
                        // authority, so every MCP connect owner and Python/uv
                        // build the step already spawned is physically
                        // cancelled and the guard awaited its settlement.
                        // Cancelling the coordinator's preparation root
                        // additionally covers any owner the step's own
                        // authority did not reach.
                        capability.cancel_conversation_preparation();
                        return Err(LocalRuntimeError::Capability {
                            detail: format!("{error:?}"),
                        });
                    }
                }
            };
            capability
                .commit(candidate.with_frozen_child(&spec.resolved, skills))
                .map_err(|error| LocalRuntimeError::Capability {
                    detail: format!("{error:?}"),
                })?;
            let resources = Arc::new(
                RuntimeResourceSnapshot::new(
                    spec.resolved.generation,
                    spec.resolved.project_instructions.clone(),
                    Some(crate::runtime::subagent::compose_child_agent_profile(
                        &spec.resolved.instructions,
                        &spec.terminal,
                    )),
                    crate::context::ContextAssembly::new(),
                    capability.current_snapshot(),
                )
                .with_capability_availability(capability.availability()),
            );
            let workflow_terminal = match &spec.terminal {
                crate::runtime::subagent::ipc::ChildTerminalMode::Normal => None,
                crate::runtime::subagent::ipc::ChildTerminalMode::WorkflowOutput {
                    output_schema: None,
                } => Some(WorkflowChildTerminal::Text),
                crate::runtime::subagent::ipc::ChildTerminalMode::WorkflowOutput {
                    output_schema: Some(output_schema),
                } => Some(WorkflowChildTerminal::Output(Arc::new(
                    WorkflowOutputLatch::new(output_schema.clone())
                        .map_err(|detail| LocalRuntimeError::Capability { detail })?,
                ))),
            };
            let workflow_output = workflow_terminal
                .as_ref()
                .and_then(WorkflowChildTerminal::latch)
                .cloned()
                .map(
                    |latch| -> Arc<dyn crate::runtime::workflow::WorkflowOutputTerminal> { latch },
                );
            let runtime = ConversationRuntime::new(RuntimeConversationConfig {
                explicit_model: true,
                agent_id: spec.child_agent_id.clone(),
                model,
                approval_mode: spec.approval_mode,
                model_timeout_policy: spec.model_timeout_policy,
                tool_deadline_policy: spec.tool_deadline_policy,
                context: ConversationContextConfig {
                    status_clock: Arc::clone(&dependencies.status_clock),

                    estimator: Arc::clone(&dependencies.estimator),
                    status_engine: spec
                        .resolved
                        .extensions
                        .agent_status_engine(Arc::clone(&dependencies.status_clock)),
                },
                tool_runtime: tool_runtime.clone(),
                capability: capability.clone(),
                resources,
                clock: None,
                initial_messages: Vec::new(),
                subagents: None,
                role: match &workflow_terminal {
                    Some(_) => {
                        crate::runtime::conversation_runtime::ConversationRole::WorkflowAgentRun {
                            output: workflow_output,
                        }
                    }
                    None => crate::runtime::conversation_runtime::ConversationRole::SubagentChild,
                },
            })?;

            runtime.retain_execution_lease(execution_lease);
            Ok(Self {
                runtime,
                tool_runtime,
                capability,
                workflow_terminal,
                resource_loader: None,
                standalone_execution: None,
            })
        })
        .await
    }

    pub(crate) fn into_subagent_child_with_route(
        self,
        activation: crate::runtime::identity::SubagentId,
        route: Arc<dyn InteractionRoute>,
    ) -> Result<LocalConversationRuntime, LocalRuntimeError> {
        let host = RuntimeClientHost::new_for_activation(
            RuntimeClientHostConfig {
                runtime: self.runtime.clone(),
                replay_limit: None,
            },
            activation,
        )?;
        let runtime = LocalConversationRuntime { core: self, host };
        runtime.runtime().install_interaction_route(route);
        runtime
            .runtime()
            .child_control()
            .expect("child runtime")
            .gate_child_turns();
        runtime.activate();
        Ok(runtime)
    }
}

#[cfg(test)]
mod tests;
