//! One private descriptor per Activation, one socket pair per invocation. A
//! waiter can cancel or disappear independently of every other call. Only
//! the parent chooses the Conversation, environment and execution binding.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::task::JoinSet;

use super::{SubagentChildSpec, descriptor};
use crate::runtime::identity::{AgentId, ConversationId, ToolExecutionId};
use crate::runtime::subagent::SubagentRegistry;
use crate::tools::background::ConversationBackgroundRegistry;
use crate::tools::environment::ToolEnvironment;
use crate::tools::native::{BASH_TOOL_NAME, jobs, support};
use rustx_host::tools::{ForegroundHandoff, terminal};
use rustx_transcript::runtime::cancellation::{CancellationSignal, ExecutionCancellation};
use rustx_transcript::runtime::types::CancellationReason;
use rustx_transcript::tools::deadline::ToolCancellationCause;
use rustx_transcript::tools::types::{
    TerminalPolicy, ToolExecutionResult, ToolExecutionStatus, ToolInvocation, ToolInvocationMode,
};

#[derive(Serialize, Deserialize)]
enum Service {
    Job(Request),
    Hook(hooks::Request),
}

mod hooks;

// Both ends of this Unix socket use the host monotonic clock. Sample in
// opposite orders so translating the Instant never extends its budget.
#[derive(Serialize, Deserialize)]
struct RelayDeadline(Duration);

impl RelayDeadline {
    fn now() -> Duration {
        rustix::time::clock_gettime(rustix::time::ClockId::Monotonic)
            .try_into()
            .expect("nonnegative monotonic clock")
    }

    fn capture(deadline: Instant) -> Self {
        let now = Self::now();
        Self(now.saturating_add(deadline.saturating_duration_since(Instant::now())))
    }

    fn local(&self, limit: Duration) -> Instant {
        let now = Instant::now();
        now.checked_add(self.0.saturating_sub(Self::now()).min(limit))
            .unwrap_or(now)
    }
}

#[derive(Serialize, Deserialize)]
struct Request {
    invocation: ToolInvocation,
    foreground_wait: Option<Duration>,
    hard_deadline: Option<RelayDeadline>,
}

impl Request {
    fn valid(&self, terminal: TerminalPolicy) -> bool {
        ConversationBackgroundRegistry::valid_child_call(
            &self.invocation,
            self.foreground_wait,
            terminal,
        )
    }
}

#[derive(Serialize, Deserialize)]
struct Reply {
    result: ToolExecutionResult,
    transferred: bool,
}

// Programmatic Bash previews can themselves fill one ordinary control frame.
const MAX_BYTES: usize = rustx_code_mode_protocol::MAX_BRIDGE_BYTES;

async fn send(
    stream: &mut (impl tokio::io::AsyncWrite + Unpin),
    value: &impl Serialize,
) -> io::Result<()> {
    let data = serde_json::to_vec(value)?;
    if data.len() > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    stream
        .write_u32(u32::try_from(data.len()).map_err(io::Error::other)?)
        .await?;
    stream.write_all(&data).await
}

async fn receive<T: serde::de::DeserializeOwned>(
    stream: &mut (impl tokio::io::AsyncRead + Unpin),
) -> io::Result<T> {
    let size = stream.read_u32().await? as usize;
    if size == 0 || size > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut data = vec![0; size];
    stream.read_exact(&mut data).await?;
    serde_json::from_slice(&data).map_err(io::Error::other)
}

#[derive(Clone)]
pub(crate) struct Client {
    channel: Arc<UnixStream>,
    supervised: Arc<[ToolExecutionId]>,
    hooks: Arc<hooks::Selection>,
    dispatched: Arc<AtomicBool>,
}

impl Client {
    pub(crate) async fn open(startup: &UnixStream) -> io::Result<Self> {
        let [channel] = descriptor::receive(startup).await?;
        let mut channel = UnixStream::from_std(channel)?;
        let (ids, hooks): (Vec<ToolExecutionId>, hooks::Selection) = tokio::time::timeout(
            rustx_execution_protocol::transport::LOCAL_HANDSHAKE_TIMEOUT,
            receive(&mut channel),
        )
        .await
        .map_err(|_| io::ErrorKind::TimedOut)??;
        Ok(Self {
            channel: Arc::new(channel),
            supervised: ids.into(),
            hooks: Arc::new(hooks),
            dispatched: Arc::default(),
        })
    }

    pub(crate) fn dispatched(&self) -> bool {
        self.dispatched.load(Ordering::Acquire)
    }

    pub(crate) fn supervised(&self) -> &[ToolExecutionId] {
        &self.supervised
    }

    pub(crate) async fn invoke(
        &self,
        invocation: &ToolInvocation,
        handoff: Option<&ForegroundHandoff>,
        cancellation: &ExecutionCancellation,
    ) -> ToolExecutionResult {
        let request = Request {
            invocation: invocation.clone(),
            foreground_wait: handoff.map(|value| value.budget),
            hard_deadline: cancellation
                .hard_deadline()
                .map(|deadline| RelayDeadline::capture(deadline.into_std())),
        };
        match self.call(request, cancellation).await {
            Ok(reply) => {
                if reply.transferred
                    && let Some(handoff) = handoff
                {
                    handoff.record_transfer();
                }
                reply.result
            }
            Err(error) => terminal(ToolExecutionStatus::OutcomeUnknown {
                detail: format!("Session Job control lost: {error}"),
            }),
        }
    }

    async fn call(
        &self,
        request: Request,
        cancellation: &ExecutionCancellation,
    ) -> io::Result<Reply> {
        let (mut caller, peer) = UnixStream::pair()?;
        descriptor::send(&self.channel, [&peer.into_std()?]).await?;
        if cancellation.is_cancelled() {
            return Ok(Reply {
                result: support::cancelled_result(cancellation.reason()),
                transferred: false,
            });
        }
        send(&mut caller, &Service::Job(request)).await?;
        self.dispatched.store(true, Ordering::Release);
        let (mut reader, mut writer) = caller.split();
        let response = receive(&mut reader);
        tokio::pin!(response);
        tokio::select! {
            reply = &mut response => reply,
            () = cancellation.cancelled() => {
                let _ = send(&mut writer, &cancellation.native_cause()).await;
                response.await
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct Relay {
    delegated: Arc<tokio::sync::Notify>,
    stop: CancellationSignal,
    task: tokio::task::JoinHandle<io::Result<()>>,
}

impl Relay {
    pub(crate) async fn start(
        startup: &UnixStream,
        agents: &SubagentRegistry,
        spec: &SubagentChildSpec,
    ) -> io::Result<Self> {
        let jobs = ShellAuthority::new(agents, spec)?;
        let hooks = Arc::new(hooks::Authority::new(agents, spec)?);
        let ids = jobs
            .as_ref()
            .filter(|jobs| jobs.policy == TerminalPolicy::Background)
            .map_or_else(Vec::new, |jobs| {
                agents.supervised_job_ids(&jobs.conversation)
            });
        let (mut parent, child) = UnixStream::pair()?;
        descriptor::send(startup, [&child.into_std()?]).await?;
        tokio::time::timeout(
            rustx_execution_protocol::transport::LOCAL_HANDSHAKE_TIMEOUT,
            send(&mut parent, &(ids, &hooks.selection)),
        )
        .await
        .map_err(|_| io::ErrorKind::TimedOut)??;
        let stop = CancellationSignal::new();
        let lifetime = stop.clone();
        let delegated = Arc::new(tokio::sync::Notify::new());
        let ready = delegated.clone();
        let task = tokio::spawn(async move {
            tokio::select! {
                biased;
                () = lifetime.cancelled() => return Ok(()),
                () = ready.notified() => {}
            }
            let mut calls = JoinSet::new();
            let mut outcome = Ok(());
            loop {
                tokio::select! {
                    biased;
                    () = lifetime.cancelled() => break,
                    Some(result) = calls.join_next(), if !calls.is_empty() => {
                        outcome = outcome.and(result.map_err(io::Error::other).and_then(std::convert::identity));
                    }
                    peer = descriptor::accept::<1>(&parent) => {
                        let Ok([peer]) = peer else { break };
                        let mut peer = match UnixStream::from_std(peer) {
                            Ok(peer) => peer,
                            Err(error) => {outcome = Err(error); break;}
                        };
                        let hooks = hooks.clone();
                        let jobs = jobs.clone();
                        let stop = lifetime.child();
                        calls.spawn(async move {
                            let service = tokio::select! {
                                biased;
                                () = stop.cancelled() => return Ok(()),
                                result = receive::<Service>(&mut peer) => result,
                            };
                            match (service,jobs) {
                                (Ok(Service::Hook(request)),_) => hooks.serve(peer,request,stop).await,
                                (Ok(Service::Job(request)),Some(jobs)) if request.valid(jobs.policy) => jobs.serve(peer,request,stop).await,
                                (Ok(Service::Job(_)),_) => {
                                    let _ = send(&mut peer, &Reply { result: support::failed_result("Terminal policy does not authorize this request"), transferred: false }).await;
                                    Ok(())
                                }
                                _ => Ok(()),
                            }
                        });
                    }
                }
            }
            lifetime.cancel();
            while let Some(result) = calls.join_next().await {
                outcome = outcome.and(
                    result
                        .map_err(io::Error::other)
                        .and_then(std::convert::identity),
                );
            }
            outcome
        });
        Ok(Self {
            delegated,
            stop,
            task,
        })
    }

    pub(crate) fn delegate(&self) {
        self.delegated.notify_one();
    }

    pub(crate) fn interrupt(&self) {
        self.stop.cancel();
    }

    pub(crate) async fn settle(mut self) -> io::Result<()> {
        self.interrupt();
        (&mut self.task).await.map_err(io::Error::other)?
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.interrupt();
    }
}

struct ShellAuthority {
    grant: crate::tools::invocation::JobAuthority,
    host_cap: Option<Duration>,
    policy: TerminalPolicy,
    agents: SubagentRegistry,
    conversation: ConversationId,
    agent: AgentId,
    workspace: std::path::PathBuf,
    environment: ToolEnvironment,
    owner: tokio::sync::OnceCell<ConversationBackgroundRegistry>,
}

impl ShellAuthority {
    fn new(agents: &SubagentRegistry, spec: &SubagentChildSpec) -> io::Result<Option<Arc<Self>>> {
        let routes = &spec.resolved.selection.routes.native;
        let policy = spec.resolved.selection.terminal;
        if spec.has_bash() != (policy != TerminalPolicy::Off) {
            return Err(io::Error::other(
                "Bash route conflicts with frozen terminal policy",
            ));
        }
        if policy == TerminalPolicy::Background {
            for name in jobs::NAMES {
                if !routes.get(name).is_some_and(|route| {
                    route.owner == rustx_declarations::capabilities::selection::ToolOwner::Jobs
                        && route.reachable()
                }) {
                    return Err(io::Error::other(format!(
                        "Background Bash requires reachable Job controls: missing {name}"
                    )));
                }
            }
        }
        if spec.has_bash() && agents.execution_scope.is_none() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        Ok(if spec.has_bash() {
            Some(Arc::new(Self {
                grant: agents.background_authority(spec),
                host_cap: spec.tool_deadline_policy.explicit_cap(),
                policy,
                agents: agents.clone(),
                conversation: spec.child_conversation_id.clone(),
                agent: spec.child_agent_id.clone(),
                workspace: spec.workspace.clone(),
                environment: ToolEnvironment::from_configured(spec.resolved.environment.clone())
                    .map_err(io::Error::other)?,
                owner: tokio::sync::OnceCell::new(),
            }))
        } else {
            None
        })
    }

    async fn serve(
        self: Arc<Self>,
        mut peer: UnixStream,
        request: Request,
        stop: CancellationSignal,
    ) -> io::Result<()> {
        let owner = self
            .owner
            .get_or_try_init(|| async {
                let jobs = self.clone();
                tokio::task::spawn_blocking(move || {
                    jobs.agents
                        .child_job_owner(&jobs.conversation, &jobs.agent, &jobs.workspace)
                })
                .await
                .map_err(io::Error::other)?
            })
            .await;
        let owner = match owner {
            Ok(owner) => owner,
            Err(error) => {
                let _ = send(
                    &mut peer,
                    &Reply {
                        result: support::failed_result(error.to_string()),
                        transferred: false,
                    },
                )
                .await;
                return Ok(());
            }
        };
        let (trigger, cancellation) =
            ExecutionCancellation::detached(stop, CancellationReason::ParentCancelled)
                .child_execution();
        let cancellation = if request.invocation.tool_name == BASH_TOOL_NAME {
            let limit = self.host_cap.unwrap_or(Duration::MAX);
            let deadline = request
                .hard_deadline
                .map(|deadline| deadline.local(limit))
                .or_else(|| {
                    self.host_cap
                        .and_then(|cap| Instant::now().checked_add(cap))
                });
            match deadline {
                Some(deadline) => cancellation.with_hard_deadline(deadline.into()),
                None => cancellation,
            }
        } else {
            cancellation
        };
        let foreground = request.invocation.mode == ToolInvocationMode::Foreground
            && request.invocation.tool_name == BASH_TOOL_NAME;
        let run = owner.execute_child_job_tool(
            request.invocation,
            request.foreground_wait,
            &self.environment,
            cancellation,
            (self.policy, self.grant.clone()),
        );
        tokio::pin!(run);
        let (result, transferred) = tokio::select! {
            biased;
            reason = receive::<ToolCancellationCause>(&mut peer) => {
                trigger.cancel(reason.unwrap_or(ToolCancellationCause::Attempt(CancellationReason::ParentCancelled)));
                run.await
            }
            reply = &mut run => reply,
        };
        let unconfirmed =
            foreground && matches!(result.status, ToolExecutionStatus::OutcomeUnknown { .. });
        let _ = send(
            &mut peer,
            &Reply {
                result,
                transferred,
            },
        )
        .await;
        if unconfirmed {
            return Err(io::Error::other(
                "child foreground Bash settlement unconfirmed",
            ));
        }
        Ok(())
    }
}
