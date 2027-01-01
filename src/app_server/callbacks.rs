mod upload;

use super::host_upload::HostUploadScope;
use super::protocol::ErrorData;
use super::protocol::{
    ClientReply, JsonRpcVersion, RequestId, ServerMessage, ServerRequest, ServerRequestMethod,
};
use crate::local_runtime::session_runtime_manager::{RuntimeIncarnationId, SessionExecutionScope};
use crate::runtime::identity::ConversationId;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

const MAX_PENDING: usize = 128;
const CLIENT_QUEUE: usize = 2 * MAX_PENDING;

struct Participant {
    threads: BTreeMap<ConversationId, Subscription>,
    sender: mpsc::Sender<Queued>,
    waker: Arc<futures_util::task::AtomicWaker>,
    closed: CancellationToken,
    overloaded: CancellationToken,
}

#[derive(Clone)]
struct Subscription {
    id: String,
    lifecycle: rustx_transcript::runtime::types::ConversationLifecycle,
    display: bool,
    provider: Option<RuntimeIncarnationId>,
}
impl Subscription {
    fn new(lifecycle: rustx_transcript::runtime::types::ConversationLifecycle) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            lifecycle,
            display: false,
            provider: None,
        }
    }

    fn accepts(&self, call: &ServerRequestMethod) -> bool {
        self.display
            || (self.provider.is_some() && matches!(call, ServerRequestMethod::ToolCall(_)))
    }
}

struct Pending {
    validity: Option<Validity>,
    dispatched: Arc<std::sync::atomic::AtomicBool>,
    thread: ConversationId,
    execution: Option<SessionExecutionScope>,
    request: ServerRequest,
    recipients: BTreeMap<String, String>,
    uploads: BTreeMap<String, upload::Candidate>,
    reply: oneshot::Sender<CallbackReply>,
}

pub(crate) enum CallbackReply {
    Message(ClientReply),
    Upload(Box<upload::CompletedUpload>),
}

impl CallbackReply {
    fn id(&self) -> &RequestId {
        match self {
            Self::Message(reply) => reply.id(),
            Self::Upload(upload) => upload.request_id(),
        }
    }
}

#[derive(Clone)]
enum Validity {
    Interaction {
        owner: std::sync::Weak<crate::session_view::host::ClientInner>,
        interaction: rustx_events::runtime::interaction::InteractionRef,
    },
    Tool(rustx_transcript::runtime::cancellation::ExecutionCancellation),
}

#[derive(Default)]
struct State {
    next: u64,
    clients: BTreeMap<String, Participant>,
    pending: BTreeMap<RequestId, Pending>,
}

pub(crate) struct Callbacks {
    incarnation: String,
    upload_budget: Arc<tokio::sync::Semaphore>,
    state: Mutex<State>,
    interactions: Mutex<BTreeMap<rustx_events::runtime::interaction::InteractionRef, RequestId>>,
}

impl std::fmt::Debug for Callbacks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Callbacks").finish_non_exhaustive()
    }
}
impl crate::session_view::host::InteractionLifecycleSink for Arc<Callbacks> {
    fn pending(
        &self,
        thread: &ConversationId,
        header: &crate::observation::interaction::ViewInteractionHeader,
        owner: std::sync::Weak<crate::session_view::host::ClientInner>,
    ) {
        self.publish_interaction(thread, header, owner);
    }

    fn retired(&self, interaction: &rustx_events::runtime::interaction::InteractionRef) {
        self.interaction_settled(interaction);
    }
    fn origin_retired(&self, conversation: &ConversationId) {
        let mut interactions = self.interactions.lock().expect("interaction callbacks");
        interactions.retain(|interaction, id| {
            if interaction.conversation_id == *conversation {
                self.resolve(id);
                false
            } else {
                true
            }
        });
    }
}

pub(crate) struct Queued {
    pub(crate) message: ServerMessage,
    pub(crate) publication: Option<Publication>,
}

pub(crate) struct Publication {
    callbacks: Arc<Callbacks>,
    client: String,
    id: RequestId,
    subscription: Subscription,
    validity: Option<Validity>,
    waker: Arc<futures_util::task::AtomicWaker>,
    dispatched: Arc<std::sync::atomic::AtomicBool>,
}
impl Publication {
    fn with_live<T>(&self, action: impl FnOnce() -> T) -> Option<T> {
        let current = || {
            let state = self.callbacks.state.lock().expect("callbacks");
            let pending = state.pending.get(&self.id)?;
            let participant = state.clients.get(&self.client)?;
            if participant.closed.is_cancelled()
                || participant
                    .threads
                    .get(&pending.thread)
                    .map(|value| &value.id)
                    != Some(&self.subscription.id)
                || pending.recipients.get(&self.client) != Some(&self.subscription.id)
            {
                return None;
            }
            Some(action())
        };
        self.subscription
            .lifecycle
            .with_running_commit(|| match &self.validity {
                Some(Validity::Interaction { owner, interaction }) => owner
                    .upgrade()?
                    .with_pending_interaction_header(interaction, |_| current())
                    .flatten(),
                Some(Validity::Tool(cancellation)) => cancellation.with_active(current).flatten(),
                None => current(),
            })
            .ok()
            .flatten()
    }
    pub(crate) fn discarded(&self, cx: &std::task::Context<'_>) -> bool {
        self.waker.register(cx.waker());
        self.with_live(|| ()).is_none()
    }
    pub(crate) fn hand_off<T>(
        &self,
        record: &str,
        accept: impl FnOnce(&str) -> std::task::Poll<std::io::Result<T>>,
    ) -> super::registration::Acceptance<T> {
        use super::registration::Acceptance;
        match self.with_live(|| {
            let result = accept(record);
            if matches!(&result, std::task::Poll::Ready(Ok(_))) {
                self.dispatched
                    .store(true, std::sync::atomic::Ordering::Release);
            }
            result
        }) {
            None => Acceptance::Discarded,
            Some(std::task::Poll::Pending) => Acceptance::Pending,
            Some(std::task::Poll::Ready(Err(error))) => Acceptance::Failed(error),
            Some(std::task::Poll::Ready(Ok(value))) => Acceptance::Accepted(None, value),
        }
    }
}

pub(crate) struct Client {
    pub(crate) id: String,
    pub(crate) messages: tokio::sync::Mutex<mpsc::Receiver<Queued>>,
    pub(crate) overloaded: CancellationToken,
    pub(crate) waker: Arc<futures_util::task::AtomicWaker>,
    callbacks: Arc<Callbacks>,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.callbacks.disconnect(&self.id);
    }
}

pub(crate) struct Ticket {
    pub(crate) id: RequestId,
    pub(crate) reply: oneshot::Receiver<CallbackReply>,
    dispatched: Arc<std::sync::atomic::AtomicBool>,
    callbacks: Arc<Callbacks>,
}
impl Drop for Ticket {
    fn drop(&mut self) {
        self.callbacks.resolve(&self.id);
    }
}

impl Default for Callbacks {
    fn default() -> Self {
        Self {
            incarnation: uuid::Uuid::new_v4().to_string(),
            upload_budget: Arc::new(tokio::sync::Semaphore::new(upload::MAX_ACTIVE)),
            state: Mutex::default(),
            interactions: Mutex::default(),
        }
    }
}

impl Callbacks {
    pub(crate) fn interaction(
        self: &Arc<Self>,
        thread: &ConversationId,
        interaction: &rustx_events::runtime::interaction::InteractionRef,
        owner: &Arc<crate::session_view::host::ClientInner>,
    ) {
        owner.with_pending_interaction_header(interaction, |header| {
            self.publish_interaction(thread, header, Arc::downgrade(owner));
        });
    }

    fn publish_interaction(
        self: &Arc<Self>,
        thread: &ConversationId,
        header: &crate::observation::interaction::ViewInteractionHeader,
        owner: std::sync::Weak<crate::session_view::host::ClientInner>,
    ) {
        let interaction = &header.interaction;
        let mut interactions = self.interactions.lock().expect("interaction callbacks");
        if interactions.contains_key(interaction) {
            return;
        }
        let Ok(mut ticket) = self.request(
            thread.clone(),
            ServerRequestMethod::Interaction {
                thread_id: thread.clone(),
                interaction: Box::new(header.clone()),
            },
            Some(Validity::Interaction {
                owner: owner.clone(),
                interaction: interaction.clone(),
            }),
        ) else {
            let interaction = interaction.clone();
            tokio::spawn(async move {
                if let Some(owner) = owner.upgrade() {
                    let _ = owner.cancel_interaction(&interaction).await;
                }
            });
            return;
        };
        interactions.insert(interaction.clone(), ticket.id.clone());
        let interaction = interaction.clone();
        tokio::spawn(async move {
            if let Ok(reply) = (&mut ticket.reply).await {
                let Some(owner) = owner.upgrade() else {
                    return;
                };
                let response = match reply {
                    CallbackReply::Message(ClientReply::Success(reply)) => {
                        super::wire::interaction_response_from_value(reply.result).ok()
                    }
                    _ => None,
                };
                if let Some(response) = response {
                    if owner
                        .respond_interaction(&interaction, response)
                        .await
                        .is_err()
                    {
                        let _ = owner.cancel_interaction(&interaction).await;
                    }
                } else {
                    let _ = owner.cancel_interaction(&interaction).await;
                }
            }
        });
    }

    pub(crate) fn interaction_settled(
        &self,
        interaction: &rustx_events::runtime::interaction::InteractionRef,
    ) {
        if let Some(id) = self
            .interactions
            .lock()
            .expect("interaction callbacks")
            .remove(interaction)
        {
            self.resolve(&id);
        }
    }
    pub(crate) fn connect(self: &Arc<Self>) -> Arc<Client> {
        let id = uuid::Uuid::new_v4().to_string();
        let (sender, receiver) = mpsc::channel(CLIENT_QUEUE);
        let closed = CancellationToken::new();
        let overloaded = CancellationToken::new();
        let waker = Arc::new(futures_util::task::AtomicWaker::new());
        self.state.lock().expect("callbacks").clients.insert(
            id.clone(),
            Participant {
                threads: BTreeMap::new(),
                sender,
                waker: waker.clone(),
                closed: closed.clone(),
                overloaded: overloaded.clone(),
            },
        );
        Arc::new(Client {
            id,
            messages: tokio::sync::Mutex::new(receiver),
            overloaded,
            waker,
            callbacks: self.clone(),
        })
    }

    pub(crate) fn subscribe(
        self: &Arc<Self>,
        client: &str,
        thread: &ConversationId,
        lifecycle: rustx_transcript::runtime::types::ConversationLifecycle,
    ) {
        let _ = self.follow(client, thread, lifecycle, None);
    }

    pub(super) fn follow(
        self: &Arc<Self>,
        client: &str,
        thread: &ConversationId,
        lifecycle: rustx_transcript::runtime::types::ConversationLifecycle,
        provider: Option<RuntimeIncarnationId>,
    ) -> Result<(), ErrorData> {
        let mut state = self.state.lock().expect("callbacks");
        let participant = state
            .clients
            .get_mut(client)
            .ok_or(ErrorData::StaleAttachment)?;
        if participant.closed.is_cancelled()
            || ((provider.is_some() || lifecycle.is_activated()) && !lifecycle.is_running())
        {
            return Err(ErrorData::StaleAttachment);
        }
        if provider.is_some() {
            participant
                .threads
                .retain(|_, sub| !sub.lifecycle.is_activated() || sub.lifecycle.is_running());
            if participant
                .threads
                .get(thread)
                .is_none_or(|sub| sub.provider.is_none())
                && participant
                    .threads
                    .values()
                    .filter(|sub| sub.provider.is_some())
                    .count()
                    >= super::connection::MAX_ATTACHMENTS
            {
                return Err(ErrorData::AttachmentCapacity);
            }
        }
        let subscription = participant
            .threads
            .entry(thread.clone())
            .and_modify(|sub| {
                if !sub.lifecycle.is_running() {
                    *sub = Subscription::new(lifecycle.clone());
                }
            })
            .or_insert_with(|| Subscription::new(lifecycle));
        if let Some(id) = provider {
            subscription.provider = Some(id);
        } else {
            subscription.display = true;
        }
        let subscription = subscription.clone();
        let sender = participant.sender.clone();
        let closed = participant.closed.clone();
        let overloaded = participant.overloaded.clone();
        let waker = participant.waker.clone();
        for pending in state.pending.values_mut().filter(|pending| {
            pending.thread == *thread
                && subscription.accepts(&pending.request.call)
                && pending.recipients.get(client) != Some(&subscription.id)
        }) {
            if sender
                .try_send(Queued {
                    message: ServerMessage::Request(self.address(
                        &pending.request,
                        client,
                        &subscription.id,
                    )),
                    publication: Some(Publication {
                        callbacks: self.clone(),
                        client: client.to_owned(),
                        id: pending.request.id.clone(),
                        subscription: subscription.clone(),
                        validity: pending.validity.clone(),
                        dispatched: pending.dispatched.clone(),
                        waker: waker.clone(),
                    }),
                })
                .is_ok()
            {
                pending
                    .recipients
                    .insert(client.to_owned(), subscription.id.clone());
                pending.uploads.remove(client);
                waker.wake();
            } else {
                closed.cancel();
                overloaded.cancel();
                break;
            }
        }
        Ok(())
    }

    pub(crate) fn unsubscribe(&self, client: &str, thread: &ConversationId) {
        self.unfollow(client, thread, None);
    }

    pub(super) fn unfollow(
        &self,
        client: &str,
        thread: &ConversationId,
        provider: Option<RuntimeIncarnationId>,
    ) {
        let mut state = self.state.lock().expect("callbacks");
        let State {
            clients, pending, ..
        } = &mut *state;
        let Some(participant) = clients.get_mut(client) else {
            return;
        };
        let Some(sub) = participant.threads.get_mut(thread) else {
            return;
        };
        match provider {
            Some(id) if Some(id) == sub.provider => sub.provider = None,
            Some(_) => return,
            None => sub.display = false,
        }
        if !sub.display && sub.provider.is_none() {
            participant.threads.remove(thread);
        }
        for pending in pending
            .values_mut()
            .filter(|pending| pending.thread == *thread)
        {
            if participant
                .threads
                .get(thread)
                .is_some_and(|sub| sub.accepts(&pending.request.call))
            {
                continue;
            }
            if pending.recipients.remove(client).is_some() {
                pending.uploads.remove(client);
                Self::resolved_for(participant, &pending.request.id, thread);
            }
        }
        participant.waker.wake();
    }

    pub(crate) fn disconnect(&self, client: &str) {
        let mut state = self.state.lock().expect("callbacks");
        if let Some(participant) = state.clients.remove(client) {
            participant.closed.cancel();
            participant.waker.wake();
        }
        for pending in state.pending.values_mut() {
            pending.recipients.remove(client);
            pending.uploads.remove(client);
        }
    }

    fn address(&self, request: &ServerRequest, client: &str, subscription: &str) -> ServerRequest {
        let mut addressed = request.clone();
        if let ServerRequestMethod::ToolCall(call) = &mut addressed.call {
            call.upload_scope = Some(Box::new(HostUploadScope {
                callback_incarnation: self.incarnation.clone(),
                connection_incarnation: client.to_owned(),
                subscription_incarnation: subscription.to_owned(),
            }));
        }
        addressed
    }

    fn request(
        self: &Arc<Self>,
        thread: ConversationId,
        method: ServerRequestMethod,
        validity: Option<Validity>,
    ) -> Result<Ticket, &'static str> {
        self.request_scoped(thread, method, validity, None)
    }

    fn request_scoped(
        self: &Arc<Self>,
        thread: ConversationId,
        method: ServerRequestMethod,
        validity: Option<Validity>,
        execution: Option<SessionExecutionScope>,
    ) -> Result<Ticket, &'static str> {
        let mut state = self.state.lock().expect("callbacks");
        if state.pending.len() >= MAX_PENDING {
            return Err("server request capacity exceeded");
        }
        state.next = state
            .next
            .checked_add(1)
            .ok_or("server request identity exhausted")?;
        let id = RequestId::String(format!("{}:{}", self.incarnation, state.next));
        let request = ServerRequest {
            jsonrpc: JsonRpcVersion::V2,
            id: id.clone(),
            call: method,
        };
        super::transport::serialize_record(&self.address(
            &request,
            &self.incarnation,
            &self.incarnation,
        ))
        .map_err(|_| "server request exceeds message limit")?;
        let mut recipients = BTreeMap::new();
        let dispatched = Arc::new(std::sync::atomic::AtomicBool::new(false));
        for (client, participant) in &state.clients {
            if let Some(subscription) = participant.threads.get(&thread)
                && !participant.closed.is_cancelled()
                && subscription.lifecycle.is_running()
                && subscription.accepts(&request.call)
            {
                if participant
                    .sender
                    .try_send(Queued {
                        message: ServerMessage::Request(self.address(
                            &request,
                            client,
                            &subscription.id,
                        )),
                        publication: Some(Publication {
                            callbacks: self.clone(),
                            client: client.clone(),
                            id: id.clone(),
                            subscription: subscription.clone(),
                            validity: validity.clone(),
                            dispatched: dispatched.clone(),
                            waker: participant.waker.clone(),
                        }),
                    })
                    .is_ok()
                {
                    recipients.insert(client.clone(), subscription.id.clone());
                    participant.waker.wake();
                } else {
                    participant.closed.cancel();
                    participant.overloaded.cancel();
                }
            }
        }
        if recipients.is_empty() && !matches!(validity, Some(Validity::Interaction { .. })) {
            return Err("no live subscribers accepted the server request");
        }
        let (reply, received) = oneshot::channel();
        state.pending.insert(
            id.clone(),
            Pending {
                validity,
                dispatched: dispatched.clone(),
                thread,
                execution,
                request,
                recipients,
                uploads: BTreeMap::new(),
                reply,
            },
        );
        Ok(Ticket {
            id,
            reply: received,
            dispatched,
            callbacks: self.clone(),
        })
    }

    pub(crate) fn respond(&self, client: &str, response: ClientReply) -> bool {
        self.respond_for(client, CallbackReply::Message(response), None)
    }

    fn respond_for(
        &self,
        client: &str,
        response: CallbackReply,
        expected_subscription: Option<&str>,
    ) -> bool {
        let (validity, subscription) = {
            let state = self.state.lock().expect("callbacks");
            let Some(pending) = state.pending.get(response.id()) else {
                return false;
            };
            let Some(subscription) = state
                .clients
                .get(client)
                .and_then(|value| value.threads.get(&pending.thread))
            else {
                return false;
            };
            if pending.recipients.get(client) != Some(&subscription.id)
                || expected_subscription.is_some_and(|id| id != subscription.id)
            {
                return false;
            }
            (pending.validity.clone(), subscription.clone())
        };
        subscription
            .lifecycle
            .with_running_commit(|| match validity {
                Some(Validity::Interaction { owner, interaction }) => owner
                    .upgrade()
                    .and_then(|owner| {
                        owner.with_pending_interaction_header(&interaction, |_| {
                            self.claim(client, &subscription.id, response)
                        })
                    })
                    .unwrap_or(false),
                Some(Validity::Tool(cancellation)) => cancellation
                    .with_active(|| self.claim(client, &subscription.id, response))
                    .unwrap_or(false),
                None => self.claim(client, &subscription.id, response),
            })
            .unwrap_or(false)
    }

    fn claim(&self, client: &str, subscription: &str, response: CallbackReply) -> bool {
        let mut state = self.state.lock().expect("callbacks");
        let id = response.id();
        let Some(pending) = state.pending.get(id) else {
            return false;
        };
        if matches!(&response, CallbackReply::Upload(upload) if upload.expired()) {
            return false;
        }
        if pending.recipients.get(client).map(String::as_str) != Some(subscription)
            || !state.clients.get(client).is_some_and(|p| {
                !p.closed.is_cancelled()
                    && p.threads.get(&pending.thread).map(|value| &value.id)
                        == pending.recipients.get(client)
            })
        {
            return false;
        }
        let pending = state
            .pending
            .remove(id)
            .expect("pending acquired under one lock");
        Self::resolved(&state, id, &pending);
        pending
            .dispatched
            .store(true, std::sync::atomic::Ordering::Release);
        let _ = pending.reply.send(response);
        true
    }

    pub(crate) fn resolve(&self, id: &RequestId) {
        let mut state = self.state.lock().expect("callbacks");
        if let Some(pending) = state.pending.remove(id) {
            Self::resolved(&state, id, &pending);
        }
    }

    fn resolved(state: &State, id: &RequestId, pending: &Pending) {
        for recipient in pending.recipients.keys() {
            if let Some(participant) = state.clients.get(recipient) {
                Self::resolved_for(participant, id, &pending.thread);
            }
        }
    }

    fn resolved_for(participant: &Participant, id: &RequestId, thread: &ConversationId) {
        let message = ServerMessage::Resolved {
            jsonrpc: JsonRpcVersion::V2,
            method: super::protocol::ServerResolvedMethod::Resolved,
            params: super::protocol::ServerRequestResolved {
                request_id: id.clone(),
                thread_id: thread.clone(),
            },
        };
        if participant
            .sender
            .try_send(Queued {
                message,
                publication: None,
            })
            .is_err()
        {
            participant.closed.cancel();
            participant.overloaded.cancel();
        }
        participant.waker.wake();
    }
}

fn host_callback_id(
    id: rustx_transcript::tools::types::ToolInvocationId,
    attempt: &crate::runtime::identity::AttemptId,
) -> Option<crate::runtime::identity::ToolCallId> {
    use rustx_transcript::tools::types::ToolInvocationId;
    match id {
        ToolInvocationId::Agent { call_id } => Some(call_id),
        ToolInvocationId::Programmatic {
            attempt_id,
            parent,
            child_sequence,
        } if &attempt_id == attempt => Some(crate::runtime::identity::ToolCallId::new(format!(
            "script:{}:{}:{child_sequence}",
            parent.assistant_message_id,
            parent.block_index.get()
        ))),
        ToolInvocationId::Workflow { .. } | ToolInvocationId::Programmatic { .. } => None,
    }
}

impl crate::tools::host::HostToolDispatcher for Arc<Callbacks> {
    fn call<'a>(
        &'a self,
        artifacts: &'a crate::tools::ArtifactStore,
        attempt: &'a crate::runtime::identity::AttemptId,
        definition: &'a crate::tools::host::HostToolDefinition,
        invocation: rustx_transcript::tools::types::ToolInvocation,
        cancellation: rustx_transcript::runtime::cancellation::ExecutionCancellation,
        execution: Option<SessionExecutionScope>,
    ) -> futures_util::future::BoxFuture<'a, rustx_transcript::tools::types::ToolExecutionResult>
    {
        Box::pin(async move {
            use {
                crate::tools::host::result,
                rustx_transcript::tools::types::ToolExecutionStatus as Status,
            };
            let conversation = artifacts.conversation_id();
            let started = std::time::Instant::now();
            let Some(call_id) = host_callback_id(invocation.id, attempt) else {
                return result(
                    Status::Failed {
                        error: "Host callbacks require an invocation in the active Agent Attempt"
                            .into(),
                    },
                    Vec::new(),
                    0,
                );
            };
            if cancellation.is_cancelled() {
                return result(
                    Status::Cancelled {
                        reason: cancellation.reason(),
                        phase: rustx_transcript::tools::types::ToolCancellationPhase::BeforeStart,
                    },
                    Vec::new(),
                    0,
                );
            }
            let request = ServerRequestMethod::ToolCall(super::protocol::HostToolCall {
                thread_id: conversation.clone(),
                turn_id: attempt.clone(),
                call_id,
                namespace: definition.namespace.clone(),
                tool: definition.name.clone(),
                arguments: invocation.arguments,
                upload_scope: None,
            });
            let mut ticket = match cancellation.with_active(|| {
                self.request_scoped(
                    conversation.clone(),
                    request,
                    Some(Validity::Tool(cancellation.clone())),
                    execution.clone(),
                )
            }) {
                Some(Ok(ticket)) => ticket,
                None => {
                    return result(
                        Status::Cancelled {
                            reason: cancellation.reason(),
                            phase:
                                rustx_transcript::tools::types::ToolCancellationPhase::BeforeStart,
                        },
                        Vec::new(),
                        0,
                    );
                }
                Some(Err(error)) => {
                    return result(
                        Status::Failed {
                            error: error.into(),
                        },
                        Vec::new(),
                        0,
                    );
                }
            };
            let unknown = || {
                Status::OutcomeUnknown { detail: "application callbacks may have external effects; no authoritative valid result was obtained".into() }
            };
            let duration = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let settled = tokio::select! {
                biased;
                reply = &mut ticket.reply => match reply {
                    Ok(CallbackReply::Upload(mut upload)) => {
                        let locator = upload.publish().await;
                        let store = artifacts.clone();
                        let elapsed = duration();
                        tokio::task::spawn_blocking(move || upload.into_result(elapsed, locator, &store))
                            .await.unwrap_or_else(|_| result(Status::Failed {
                                error: "Hosted result projection failed".into(),
                            }, Vec::new(), duration()))
                    },
                    Ok(CallbackReply::Message(ClientReply::Success(reply))) => match serde_json::from_value::<super::protocol::HostToolResponse>(reply.result) {
                        Ok(response) => upload::complete_message(
                            response, execution, artifacts, &cancellation, duration,
                        ).await,
                        Err(_) => result(unknown(), Vec::new(), duration()),
                    },
                    Ok(CallbackReply::Message(ClientReply::Error(_))) | Err(_) => {
                        result(unknown(), Vec::new(), duration())
                    },
                },
                () = cancellation.cancelled() => result(
                    if ticket.dispatched.load(std::sync::atomic::Ordering::Acquire) { unknown() }
                    else { Status::Cancelled { reason:cancellation.reason(), phase:rustx_transcript::tools::types::ToolCancellationPhase::BeforeStart } },
                    Vec::new(), duration()),
            };
            drop(ticket);
            settled
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_server::protocol::{ClientSuccess, HostToolCall};
    use std::time::Duration;
    fn running_lifecycle() -> rustx_transcript::runtime::types::ConversationLifecycle {
        let lifecycle = rustx_transcript::runtime::types::ConversationLifecycle::new();
        assert!(lifecycle.activate());
        lifecycle
    }
    impl Callbacks {
        fn subscribe_test(self: &Arc<Self>, client: &str, thread: &ConversationId) {
            self.subscribe(client, thread, running_lifecycle());
        }
    }
    fn method(thread: ConversationId) -> ServerRequestMethod {
        ServerRequestMethod::ToolCall(HostToolCall {
            thread_id: thread,
            turn_id: crate::runtime::identity::AttemptId::new("attempt"),
            call_id: crate::runtime::identity::ToolCallId::new("call"),
            namespace: Some("business".into()),
            tool: "lookup".into(),
            arguments: serde_json::json!({}),
            upload_scope: None,
        })
    }
    fn reply(id: RequestId, value: serde_json::Value) -> ClientReply {
        ClientReply::Success(ClientSuccess {
            jsonrpc: JsonRpcVersion::V2,
            id,
            result: value,
        })
    }

    #[tokio::test]
    async fn tool_provider_keeps_its_call_across_display_changes_but_only_displays_get_questions() {
        let callbacks = Arc::new(Callbacks::default());
        let client = callbacks.connect();
        let thread = ConversationId::generate();
        let lifecycle = running_lifecycle();
        let incarnation = serde_json::from_str("1").unwrap();
        let other = serde_json::from_str("2").unwrap();
        let mut messages = client.messages.lock().await;
        callbacks.subscribe(&client.id, &thread, lifecycle.clone());
        let tool = callbacks
            .request(thread.clone(), method(thread.clone()), None)
            .unwrap();
        let candidate = upload_candidate(&callbacks, &client.id, &tool.id);
        assert!(matches!(
            messages.try_recv().unwrap().message,
            ServerMessage::Request(_)
        ));
        callbacks
            .follow(&client.id, &thread, lifecycle.clone(), Some(incarnation))
            .unwrap();
        callbacks.unsubscribe(&client.id, &thread);
        callbacks.unfollow(&client.id, &thread, Some(other));
        let request = rustx_events::runtime::interaction::InteractionRequest {
            id: crate::runtime::identity::InteractionId::new("question"),
            conversation_id: thread.clone(),
            execution: rustx_events::runtime::interaction::InteractionExecution::Attempt {
                attempt_id: crate::runtime::identity::AttemptId::new("provider-attempt"),
                turn: 1,
            },
            kind: rustx_events::runtime::interaction::InteractionKind::Approval {
                approval_mode:
                    rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::Plan,
                cwd: None,
                invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                    call_id: crate::runtime::identity::ToolCallId::new("call"),
                },
                tool_id: crate::runtime::identity::ToolId::new("provider-tool"),
                tool_name: "provider".into(),
                origin: rustx_transcript::tools::types::ToolOrigin::Builtin,
                mode: rustx_transcript::tools::types::ToolInvocationMode::Foreground,
                arguments: serde_json::Value::Null,
                reason: "head test".into(),
            },
        };
        let header = crate::observation::interaction::interaction_request_header(
            &request,
            rustx_events::runtime::interaction::InteractionSource::Primary,
        );
        let prompt = || ServerRequestMethod::Interaction {
            thread_id: thread.clone(),
            interaction: Box::new(header.clone()),
        };
        assert!(callbacks.request(thread.clone(), prompt(), None).is_err());
        let background = callbacks
            .request(thread.clone(), method(thread.clone()), None)
            .unwrap();
        assert!(
            matches!(messages.try_recv().unwrap().message, ServerMessage::Request(r) if r.id == background.id)
        );
        callbacks.subscribe(&client.id, &thread, lifecycle.clone());
        let question = callbacks.request(thread.clone(), prompt(), None).unwrap();
        assert!(
            matches!(messages.try_recv().unwrap().message, ServerMessage::Request(r) if r.id == question.id)
        );
        callbacks.unsubscribe(&client.id, &thread);
        assert!(
            matches!(messages.try_recv().unwrap().message, ServerMessage::Resolved{params, ..} if params.request_id == question.id)
        );
        assert!(!callbacks.respond(
            &client.id,
            reply(question.id.clone(), serde_json::Value::Null)
        ));
        callbacks.subscribe(&client.id, &thread, lifecycle);
        assert!(
            matches!(messages.try_recv().unwrap().message, ServerMessage::Request(r) if r.id == question.id)
        );
        assert!(messages.try_recv().is_err());
        assert_eq!(
            upload_candidate(&callbacks, &client.id, &tool.id).subscription_incarnation,
            candidate.subscription_incarnation
        );
        callbacks.unsubscribe(&client.id, &thread);
        assert!(callbacks.respond(&client.id, reply(tool.id.clone(), serde_json::json!({}))));
        callbacks.unfollow(&client.id, &thread, Some(incarnation));
        assert!(!callbacks.respond(
            &client.id,
            reply(background.id.clone(), serde_json::json!({}))
        ));
        assert!(
            callbacks
                .request(thread.clone(), method(thread), None)
                .is_err()
        );
    }

    fn upload_candidate(
        callbacks: &Callbacks,
        client: &str,
        id: &RequestId,
    ) -> crate::app_server::host_upload::HostUploadCandidate {
        let state = callbacks.state.lock().unwrap();
        let pending = &state.pending[id];
        let ServerRequestMethod::ToolCall(call) = &pending.request.call else {
            unreachable!()
        };
        crate::app_server::host_upload::HostUploadCandidate {
            callback_incarnation: callbacks.incarnation.clone().try_into().unwrap(),
            connection_incarnation: client.to_owned().try_into().unwrap(),
            subscription_incarnation: pending.recipients[client].clone().try_into().unwrap(),
            request_id: id.clone(),
            thread_id: call.thread_id.clone(),
            turn_id: call.turn_id.clone(),
            call_id: call.call_id.clone(),
            upload_id: uuid::Uuid::new_v4().to_string().try_into().unwrap(),
        }
    }

    fn race_case(end_first: bool, small_error: bool, replace: bool) {
        use crate::app_server::host_upload::{
            HostUploadBeginParams, HostUploadEndParams, HostUploadMethod, HostUploadRefusal,
            canonical_digest,
        };
        use crate::app_server::protocol::{ClientError, ClientRpcError};
        let callbacks = Arc::new(Callbacks::default());
        let thread = ConversationId::generate();
        let host = callbacks.connect();
        let other = callbacks.connect();
        callbacks.subscribe_test(&host.id, &thread);
        callbacks.subscribe_test(&other.id, &thread);
        let mut ticket = callbacks
            .request(thread.clone(), method(thread.clone()), None)
            .unwrap();
        let candidate = upload_candidate(&callbacks, &host.id, &ticket.id);
        let begin = HostUploadMethod::Begin(HostUploadBeginParams {
            candidate: candidate.clone(),
            success: true,
            count: 0,
            total: "0".to_owned().try_into().unwrap(),
        });
        let end = |digest: [u8; 32]| {
            HostUploadMethod::End(HostUploadEndParams {
                candidate: candidate.clone(),
                success: true,
                count: 0,
                total: "0".to_owned().try_into().unwrap(),
                digest: format!("{:x}", sha2::digest::Output::<sha2::Sha256>::from(digest))
                    .try_into()
                    .unwrap(),
            })
        };
        assert_eq!(callbacks.upload(&host.id, begin), Ok(false));
        assert_eq!(
            callbacks.upload(&host.id, end([0; 32])),
            Err(HostUploadRefusal::DigestMismatch)
        );
        assert!(matches!(
            ticket.reply.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        if replace {
            callbacks.unsubscribe(&host.id, &thread);
            callbacks.subscribe_test(&host.id, &thread);
        }
        let small = if small_error {
            ClientReply::Error(ClientError {
                jsonrpc: JsonRpcVersion::V2,
                id: ticket.id.clone(),
                error: ClientRpcError {
                    code: -32000,
                    message: "fixture".into(),
                    data: None,
                },
            })
        } else {
            reply(ticket.id.clone(), serde_json::json!({"invalid":true}))
        };
        let end_wins = end_first && !replace;
        let end = end(canonical_digest(&[]));
        if end_first {
            assert_eq!(
                callbacks.upload(&host.id, end.clone()),
                if replace {
                    Err(HostUploadRefusal::Foreign)
                } else {
                    Ok(false)
                }
            );
        }
        assert_eq!(callbacks.respond(&other.id, small), !end_wins);
        match ticket.reply.try_recv().expect("exactly one winner") {
            CallbackReply::Upload(value) => {
                assert!(end_wins);
                let directory = tempfile::tempdir().unwrap();
                let artifacts =
                    crate::tools::ArtifactStore::new(ConversationId::generate(), directory.path())
                        .unwrap();
                assert_eq!(value.into_result(0, None, &artifacts).content, Vec::new());
            }
            CallbackReply::Message(ClientReply::Error(_)) => assert!(small_error && !end_wins),
            CallbackReply::Message(ClientReply::Success(value)) => {
                assert!(!small_error && !end_wins);
                assert_eq!(value.result, serde_json::json!({"invalid":true}));
            }
        }
        assert_eq!(
            callbacks.upload(&host.id, end),
            Err(HostUploadRefusal::Late),
            "no reopening after the winner"
        );
    }

    #[tokio::test]
    async fn only_a_verified_end_can_compete_with_an_ordinary_reply() {
        for (end_first, small_error, replace) in [
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (true, true, false),
            (true, false, true),
        ] {
            race_case(end_first, small_error, replace);
        }
    }

    fn upload_texts(
        callbacks: &Callbacks,
        client: &str,
        candidate: crate::app_server::host_upload::HostUploadCandidate,
        texts: &[String],
    ) {
        use crate::app_server::host_upload::{
            HostUploadBeginParams, HostUploadChunkParams, HostUploadDescriptorsParams,
            HostUploadEndParams, HostUploadItem, HostUploadMethod, MAX_CHUNK_BYTES,
            MAX_DESCRIPTORS, canonical_digest,
        };
        use base64::Engine as _;
        use sha2::{Digest as _, Sha256};

        let numeric = |n: usize| n.to_string().try_into().unwrap();
        let items: Vec<_> = texts
            .iter()
            .map(|text| HostUploadItem {
                type_tag: 1,
                length: numeric(text.len()),
            })
            .collect();
        let begin = HostUploadMethod::Begin(HostUploadBeginParams {
            candidate: candidate.clone(),
            success: true,
            count: items.len().try_into().unwrap(),
            total: numeric(texts.iter().map(String::len).sum()),
        });
        assert!(serde_json::to_vec(&begin).unwrap().len() < 1024 * 1024);
        assert_eq!(callbacks.upload(client, begin), Ok(false));
        let mut sequence = 0;
        for (index, text) in texts.iter().enumerate() {
            if index % MAX_DESCRIPTORS == 0 {
                let page = HostUploadMethod::Descriptors(HostUploadDescriptorsParams {
                    candidate: candidate.clone(),
                    offset: index.try_into().unwrap(),
                    items: items[index..items.len().min(index + MAX_DESCRIPTORS)].to_vec(),
                });
                let encoded = serde_json::to_vec(&page).unwrap();
                assert!(encoded.len() < 1024 * 1024);
                assert_eq!(
                    callbacks.upload(client, serde_json::from_slice(&encoded).unwrap()),
                    Ok(false)
                );
            }
            for (chunk_index, chunk) in text.as_bytes().chunks(MAX_CHUNK_BYTES).enumerate() {
                sequence += 1;
                let message = HostUploadMethod::Chunk(HostUploadChunkParams {
                    candidate: candidate.clone(),
                    item_index: u32::try_from(index).unwrap(),
                    sequence: numeric(sequence),
                    offset: numeric(chunk_index * MAX_CHUNK_BYTES),
                    data_base64: base64::engine::general_purpose::STANDARD.encode(chunk),
                    sha256: format!("{:x}", Sha256::digest(chunk)).try_into().unwrap(),
                });
                assert_eq!(callbacks.upload(client, message.clone()), Ok(false));
                assert_eq!(callbacks.upload(client, message), Ok(true));
            }
        }
        let digest = canonical_digest(
            &texts
                .iter()
                .map(|text| (1, text.as_bytes()))
                .collect::<Vec<_>>(),
        );
        let end = HostUploadMethod::End(HostUploadEndParams {
            candidate,
            success: true,
            count: items.len().try_into().unwrap(),
            total: numeric(texts.iter().map(String::len).sum()),
            digest: format!("{:x}", sha2::digest::Output::<Sha256>::from(digest))
                .try_into()
                .unwrap(),
        });
        assert!(serde_json::to_vec(&end).unwrap().len() < 1024 * 1024);
        assert_eq!(callbacks.upload(client, end), Ok(false));
    }

    #[tokio::test]
    async fn hosted_original_preserves_empty_items_and_split_utf8_for_both_reply_paths() {
        use crate::app_server::host_upload::{MAX_CHUNK_BYTES, PREVIEW_ITEMS};
        use crate::app_server::protocol::{HostToolContent, HostToolResponse};
        use {
            rustx_transcript::runtime::cancellation::{CancellationSignal, ExecutionCancellation},
            rustx_transcript::runtime::types::CancellationReason,
        };
        for (count, large) in [(PREVIEW_ITEMS + 3, false), (40_000, true), (40_000, false)] {
            let callbacks = Arc::new(Callbacks::default());
            let thread = ConversationId::generate();
            let directory = tempfile::tempdir().unwrap();
            let artifacts =
                crate::tools::ArtifactStore::new(thread.clone(), directory.path()).unwrap();
            let host = callbacks.connect();
            callbacks.subscribe_test(&host.id, &thread);
            let mut ticket = callbacks
                .request(thread.clone(), method(thread), None)
                .unwrap();
            let candidate = upload_candidate(&callbacks, &host.id, &ticket.id);
            let mut texts = vec![String::new(); count];
            if large || count < 40_000 {
                texts[1] = format!(
                    "{}🦀\n\"\\",
                    "a".repeat(if large { MAX_CHUNK_BYTES - 1 } else { 1 })
                );
                texts[count - 2] = "last".into();
            }
            let expected = HostToolResponse {
                success: true,
                content_items: texts
                    .iter()
                    .map(|text| HostToolContent::Text { text: text.clone() })
                    .collect(),
            };
            upload_texts(&callbacks, &host.id, candidate, &texts);
            let CallbackReply::Upload(upload) = ticket.reply.try_recv().unwrap() else {
                panic!("missing verified upload")
            };
            let streamed = upload.into_result(0, None, &artifacts);
            let cancellation = ExecutionCancellation::detached(
                CancellationSignal::new(),
                CancellationReason::UserRequested,
            );
            let ordinary =
                upload::complete_message(expected.clone(), None, &artifacts, &cancellation, || 0)
                    .await;
            assert_eq!(streamed.content, ordinary.content);
            for result in [streamed, ordinary] {
                assert_eq!(
                    result.status,
                    rustx_transcript::tools::types::ToolExecutionStatus::Success
                );
                assert!(result.truncation.as_ref().unwrap().truncated);
                assert!(
                    matches!(result.content.as_slice(), [rustx_transcript::tools::types::ToolResultContent::Text(block)] if block.text.len() <= rustx_transcript::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES)
                );
                let original = crate::tools::ArtifactStore::open_archive_reader(
                    artifacts.root(),
                    &result.artifacts[0].artifact_id,
                )
                .unwrap();
                assert_eq!(
                    serde_json::from_reader::<_, HostToolResponse>(std::io::BufReader::new(
                        original
                    ))
                    .unwrap(),
                    expected
                );
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn duplicate_chunks_do_not_refresh_idle_and_fresh_chunks_do_not_extend_total() {
        use crate::app_server::host_upload::{
            HostUploadBeginParams, HostUploadChunkParams, HostUploadItem, HostUploadMethod,
            HostUploadRefusal,
        };
        for idle in [true, false] {
            let callbacks = Arc::new(Callbacks::default());
            let thread = ConversationId::generate();
            let host = callbacks.connect();
            callbacks.subscribe_test(&host.id, &thread);
            let mut ticket = callbacks
                .request(thread.clone(), method(thread), None)
                .unwrap();
            let candidate = upload_candidate(&callbacks, &host.id, &ticket.id);
            let numeric = |n: usize| n.to_string().try_into().unwrap();
            let begin = HostUploadMethod::Begin(HostUploadBeginParams {
                candidate: candidate.clone(),
                success: true,
                count: 1,
                total: numeric(12),
            });
            let page = HostUploadMethod::Descriptors(
                crate::app_server::host_upload::HostUploadDescriptorsParams {
                    candidate: candidate.clone(),
                    offset: 0,
                    items: vec![HostUploadItem {
                        type_tag: 1,
                        length: numeric(12),
                    }],
                },
            );
            let chunk = |offset: usize| {
                HostUploadMethod::Chunk(HostUploadChunkParams {
                    candidate: candidate.clone(),
                    item_index: 0,
                    sequence: numeric(offset + 1),
                    offset: numeric(offset),
                    data_base64: "YQ==".into(),
                    sha256: "ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb"
                        .to_owned()
                        .try_into()
                        .unwrap(),
                })
            };
            assert_eq!(callbacks.upload(&host.id, begin.clone()), Ok(false));
            assert_eq!(callbacks.upload(&host.id, page), Ok(false));
            assert_eq!(callbacks.upload(&host.id, chunk(0)), Ok(false));
            if idle {
                tokio::time::advance(Duration::from_secs(9)).await;
                assert_eq!(callbacks.upload(&host.id, chunk(0)), Ok(true));
                tokio::time::advance(Duration::from_secs(1)).await;
            } else {
                for offset in 1..=6 {
                    tokio::time::advance(Duration::from_secs(9)).await;
                    assert_eq!(callbacks.upload(&host.id, chunk(offset)), Ok(false));
                }
                tokio::time::advance(Duration::from_secs(6)).await;
            }
            assert_eq!(
                callbacks.upload(&host.id, begin),
                Err(HostUploadRefusal::Expired)
            );
            assert!(matches!(
                ticket.reply.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
            assert!(callbacks.respond(&host.id, reply(ticket.id.clone(), serde_json::json!({}))));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn upload_begin_cannot_renew_the_original_invocation_deadline() {
        use crate::app_server::host_upload::{
            HostUploadBeginParams, HostUploadMethod, HostUploadRefusal,
        };
        use {
            rustx_transcript::runtime::cancellation::{CancellationSignal, ExecutionCancellation},
            rustx_transcript::runtime::types::CancellationReason,
        };
        let callbacks = Arc::new(Callbacks::default());
        let conversation = ConversationId::generate();
        let host = callbacks.connect();
        callbacks.subscribe_test(&host.id, &conversation);
        let cutoff = tokio::time::Instant::now() + Duration::from_secs(4);
        let cancellation = ExecutionCancellation::detached(
            CancellationSignal::new(),
            CancellationReason::UserRequested,
        )
        .with_hard_deadline(cutoff);
        let mut ticket = callbacks
            .request_scoped(
                conversation.clone(),
                method(conversation),
                Some(Validity::Tool(cancellation.clone())),
                None,
            )
            .unwrap();
        tokio::time::advance(Duration::from_secs(3)).await;
        let begin = HostUploadMethod::Begin(HostUploadBeginParams {
            candidate: upload_candidate(&callbacks, &host.id, &ticket.id),
            success: true,
            count: 1,
            total: "1".to_owned().try_into().unwrap(),
        });
        assert_eq!(callbacks.upload(&host.id, begin.clone()), Ok(false));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(tokio::time::Instant::now(), cutoff);
        assert!(!cancellation.is_cancelled());
        assert_eq!(
            callbacks.upload(&host.id, begin),
            Err(HostUploadRefusal::Expired)
        );
        assert!(matches!(
            ticket.reply.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn saturated_host_can_abort_one_candidate_and_another_host_can_still_claim() {
        use crate::app_server::host_upload::{
            HostUploadAbortParams, HostUploadBeginParams, HostUploadDescriptorsParams,
            HostUploadItem, HostUploadMethod, HostUploadRefusal, MAX_DESCRIPTORS,
        };
        let callbacks = Arc::new(Callbacks::default());
        let thread = ConversationId::generate();
        let a = callbacks.connect();
        let b = callbacks.connect();
        callbacks.subscribe_test(&a.id, &thread);
        callbacks.subscribe_test(&b.id, &thread);
        let mut tickets = (0..5)
            .map(|_| {
                callbacks
                    .request(thread.clone(), method(thread.clone()), None)
                    .unwrap()
            })
            .collect::<Vec<_>>();
        let begin = |client: &str, id: &RequestId| {
            HostUploadMethod::Begin(HostUploadBeginParams {
                candidate: upload_candidate(&callbacks, client, id),
                success: true,
                count: 40_000,
                total: "0".to_owned().try_into().unwrap(),
            })
        };
        let first = begin(&a.id, &tickets[0].id);
        assert_eq!(callbacks.upload(&a.id, first.clone()), Ok(false));
        let page = HostUploadMethod::Descriptors(HostUploadDescriptorsParams {
            candidate: first.candidate().clone(),
            offset: 0,
            items: vec![
                HostUploadItem {
                    type_tag: 1,
                    length: "0".to_owned().try_into().unwrap(),
                };
                MAX_DESCRIPTORS
            ],
        });
        assert_eq!(callbacks.upload(&a.id, page.clone()), Ok(false));
        for ticket in &tickets[1..4] {
            assert_eq!(callbacks.upload(&a.id, begin(&a.id, &ticket.id)), Ok(false));
        }
        let overflow = begin(&a.id, &tickets[4].id);
        assert_eq!(
            callbacks.upload(&a.id, overflow.clone()),
            Err(HostUploadRefusal::Capacity)
        );
        assert_eq!(
            callbacks.upload(&b.id, begin(&b.id, &tickets[4].id)),
            Ok(false)
        );
        assert_eq!(
            callbacks.upload(
                &a.id,
                HostUploadMethod::Abort(HostUploadAbortParams {
                    candidate: first.candidate().clone(),
                })
            ),
            Ok(false)
        );
        assert_eq!(callbacks.upload(&a.id, page), Err(HostUploadRefusal::Late));
        assert_eq!(callbacks.upload(&a.id, first), Err(HostUploadRefusal::Late));
        assert_eq!(callbacks.upload(&a.id, overflow), Ok(false));
        assert!(callbacks.respond(&b.id, reply(tickets[4].id.clone(), serde_json::json!({}))));
        assert!(matches!(
            tickets[4].reply.try_recv(),
            Ok(CallbackReply::Message(_))
        ));
        assert_eq!(
            callbacks.upload_budget.available_permits(),
            upload::MAX_ACTIVE - 3
        );
    }

    #[tokio::test]
    async fn detach_revokes_only_the_departing_subscriber_without_leaking_capacity() {
        let callbacks = Arc::new(Callbacks::default());
        let thread = ConversationId::generate();
        let a = callbacks.connect();
        let b = callbacks.connect();
        callbacks.subscribe_test(&b.id, &thread);
        for _ in 0..130 {
            callbacks.subscribe_test(&a.id, &thread);
            let mut ticket = callbacks
                .request(thread.clone(), method(thread.clone()), None)
                .unwrap();
            let queued = a.messages.lock().await.recv().await.unwrap();
            let publication = queued.publication.unwrap();
            assert_eq!(publication.with_live(|| ()), Some(()));
            b.messages.lock().await.recv().await.unwrap();
            callbacks.unsubscribe(&a.id, &thread);
            assert_eq!(publication.with_live(|| ()), None);
            let ServerMessage::Resolved { params, .. } =
                a.messages.lock().await.recv().await.unwrap().message
            else {
                panic!("subscriber retirement")
            };
            assert_eq!(params.request_id, ticket.id);
            assert!(ticket.reply.try_recv().is_err());
            assert!(!callbacks.respond(&a.id, reply(ticket.id.clone(), serde_json::json!({}))));
            assert!(callbacks.respond(&b.id, reply(ticket.id.clone(), serde_json::json!({}))));
            (&mut ticket.reply).await.unwrap();
            b.messages.lock().await.recv().await.unwrap();
            assert!(a.messages.lock().await.try_recv().is_err());
            assert!(!a.overloaded.is_cancelled());
        }
    }
    #[tokio::test]
    async fn broadcast_first_response_invalid_payload_disconnect_and_replay() {
        let callbacks = Arc::new(Callbacks::default());
        let thread = ConversationId::generate();
        let a = callbacks.connect();
        let b = callbacks.connect();
        let stranger = callbacks.connect();
        callbacks.subscribe_test(&a.id, &thread);
        callbacks.subscribe_test(&b.id, &thread);
        let mut ticket = callbacks
            .request(thread.clone(), method(thread.clone()), None)
            .unwrap();
        let ServerMessage::Request(first) = a.messages.lock().await.recv().await.unwrap().message
        else {
            panic!()
        };
        let ServerMessage::Request(second) = b.messages.lock().await.recv().await.unwrap().message
        else {
            panic!()
        };
        assert_eq!(first.id, second.id);
        assert!(!callbacks.respond(&stranger.id, reply(first.id.clone(), serde_json::json!({}))));
        callbacks.disconnect(&a.id);
        assert!(!callbacks.respond(&a.id, reply(first.id.clone(), serde_json::json!({}))));
        let resumed = callbacks.connect();
        callbacks.subscribe_test(&resumed.id, &thread);
        let ServerMessage::Request(replayed) =
            resumed.messages.lock().await.recv().await.unwrap().message
        else {
            panic!()
        };
        let expected_replay = {
            let state = callbacks.state.lock().unwrap();
            callbacks.address(
                &first,
                &resumed.id,
                &state.pending[&first.id].recipients[&resumed.id],
            )
        };
        assert_eq!(replayed, expected_replay);
        assert_ne!(replayed, first);
        assert!(callbacks.respond(
            &b.id,
            reply(first.id.clone(), serde_json::json!("invalid domain"))
        ));
        assert!(!callbacks.respond(
            &resumed.id,
            reply(first.id, serde_json::json!({"success":true}))
        ));
        assert!(matches!(
            (&mut ticket.reply).await.unwrap(),
            CallbackReply::Message(ClientReply::Success(_))
        ));
        assert!(matches!(
            resumed
                .messages
                .lock()
                .await
                .recv()
                .await
                .map(|q| q.message),
            Some(ServerMessage::Resolved { .. })
        ));
        callbacks.unsubscribe(&resumed.id, &thread);
        callbacks.subscribe_test(&resumed.id, &thread);
        assert!(resumed.messages.lock().await.try_recv().is_err());
    }

    #[tokio::test]
    async fn reconnect_replays_the_entire_pending_bound_before_the_reader_runs() {
        let callbacks = Arc::new(Callbacks::default());
        let thread = ConversationId::generate();
        let original = callbacks.connect();
        callbacks.subscribe_test(&original.id, &thread);
        let mut tickets = Vec::new();
        for _ in 0..MAX_PENDING {
            tickets.push(
                callbacks
                    .request(thread.clone(), method(thread.clone()), None)
                    .unwrap(),
            );
            original.messages.lock().await.recv().await.unwrap();
        }
        callbacks.disconnect(&original.id);
        let resumed = callbacks.connect();
        callbacks.subscribe_test(&resumed.id, &thread);
        assert!(!resumed.overloaded.is_cancelled());
        let mut expected: std::collections::BTreeSet<_> =
            tickets.iter().map(|ticket| ticket.id.clone()).collect();
        let mut ids = Vec::new();
        for _ in 0..MAX_PENDING {
            let queued = resumed.messages.lock().await.recv().await.unwrap();
            let ServerMessage::Request(request) = queued.message else {
                panic!("same live request")
            };
            assert!(expected.remove(&request.id));
            ids.push(request.id);
            assert_eq!(queued.publication.unwrap().with_live(|| ()), Some(()));
        }
        assert!(expected.is_empty());
        for id in ids {
            assert!(callbacks.respond(&resumed.id, reply(id, serde_json::json!({}))));
        }
        for mut ticket in tickets {
            (&mut ticket.reply).await.unwrap();
        }
        assert!(!resumed.overloaded.is_cancelled());
        for _ in 0..MAX_PENDING {
            assert!(matches!(
                resumed.messages.lock().await.recv().await.unwrap().message,
                ServerMessage::Resolved { .. }
            ));
        }
        assert!(resumed.messages.lock().await.try_recv().is_err());
    }

    #[tokio::test]
    async fn retired_native_incarnation_is_fenced_before_closed_delivery() {
        let callbacks = Arc::new(Callbacks::default());
        let thread = ConversationId::generate();
        let old = callbacks.connect();
        let old_lifecycle = running_lifecycle();
        callbacks.subscribe(&old.id, &thread, old_lifecycle.clone());
        let old_ticket = callbacks
            .request(thread.clone(), method(thread.clone()), None)
            .unwrap();
        let old_queued = old.messages.lock().await.recv().await.unwrap();
        assert!(old_lifecycle.begin_drain());
        assert_eq!(old_queued.publication.unwrap().with_live(|| ()), None);
        assert!(!callbacks.respond(&old.id, reply(old_ticket.id.clone(), serde_json::json!({}))));
        drop(old_ticket);
        old.messages.lock().await.recv().await.unwrap();
        let current = callbacks.connect();
        let next_lifecycle = rustx_transcript::runtime::types::ConversationLifecycle::new();
        callbacks.subscribe(&current.id, &thread, next_lifecycle.clone());
        assert!(next_lifecycle.activate());
        let mut ticket = callbacks
            .request(thread.clone(), method(thread), None)
            .unwrap();
        assert!(old.messages.lock().await.try_recv().is_err());
        let queued = current.messages.lock().await.recv().await.unwrap();
        assert!(queued.publication.unwrap().with_live(|| ()).is_some());
        assert!(!callbacks.respond(&old.id, reply(ticket.id.clone(), serde_json::json!({}))));
        assert!(callbacks.respond(&current.id, reply(ticket.id.clone(), serde_json::json!({}))));
        (&mut ticket.reply).await.unwrap();
    }

    #[tokio::test]
    async fn first_rpc_error_wins_and_cancellation_retires() {
        let callbacks = Arc::new(Callbacks::default());
        let client = callbacks.connect();
        let thread = ConversationId::generate();
        callbacks.subscribe_test(&client.id, &thread);
        let mut ticket = callbacks
            .request(thread.clone(), method(thread.clone()), None)
            .unwrap();
        let error = ClientReply::Error(super::super::protocol::ClientError {
            jsonrpc: JsonRpcVersion::V2,
            id: ticket.id.clone(),
            error: super::super::protocol::ClientRpcError {
                code: -32000,
                message: "failed".into(),
                data: None,
            },
        });
        assert!(callbacks.respond(&client.id, error));
        assert!(!callbacks.respond(&client.id, reply(ticket.id.clone(), serde_json::json!({}))));
        assert!(matches!(
            (&mut ticket.reply).await.unwrap(),
            CallbackReply::Message(ClientReply::Error(_))
        ));
        let next = callbacks
            .request(thread.clone(), method(thread), None)
            .unwrap();
        let id = next.id.clone();
        drop(next);
        assert!(!callbacks.respond(&client.id, reply(id, serde_json::json!({}))));
    }
    #[tokio::test]
    async fn canceled_and_replaced_requests_are_fenced_at_carrier_acceptance() {
        use super::super::registration::Acceptance;
        use rustx_transcript::runtime::cancellation::{CancellationSignal, ExecutionCancellation};
        use rustx_transcript::runtime::types::CancellationReason;
        let callbacks = Arc::new(Callbacks::default());
        let client = callbacks.connect();
        let thread = ConversationId::generate();
        callbacks.subscribe_test(&client.id, &thread);
        let signal = CancellationSignal::new();
        let cancellation =
            ExecutionCancellation::detached(signal.clone(), CancellationReason::UserRequested);
        let ticket = callbacks
            .request(
                thread.clone(),
                method(thread.clone()),
                Some(Validity::Tool(cancellation)),
            )
            .unwrap();
        let queued = client.messages.lock().await.recv().await.unwrap();
        signal.cancel();
        assert!(matches!(
            queued.publication.unwrap().hand_off("record", |_| panic!(
                "canceled request must not reach carrier"
            )),
            Acceptance::<()>::Discarded
        ));
        assert!(!callbacks.respond(&client.id, reply(ticket.id.clone(), serde_json::json!({}))));
        drop(ticket);
        let ticket = callbacks
            .request(thread.clone(), method(thread.clone()), None)
            .unwrap();
        let queued = loop {
            let queued = client.messages.lock().await.recv().await.unwrap();
            if queued.publication.is_some() {
                break queued;
            }
        };
        callbacks.unsubscribe(&client.id, &thread);
        callbacks.subscribe_test(&client.id, &thread);
        assert!(matches!(
            queued.publication.unwrap().hand_off("record", |_| panic!(
                "replaced subscription must not reach carrier"
            )),
            Acceptance::<()>::Discarded
        ));
        let retired = client.messages.lock().await.recv().await.unwrap();
        assert!(matches!(retired.message, ServerMessage::Resolved { .. }));
        let replay = client.messages.lock().await.recv().await.unwrap();
        assert!(matches!(
            replay
                .publication
                .unwrap()
                .hand_off("record", |_| std::task::Poll::Ready(Ok(()))),
            Acceptance::Accepted(_, ())
        ));
        drop(ticket);
    }

    #[tokio::test]
    async fn dispatch_cancellation_and_claim_order_preserve_only_known_evidence() {
        use rustx_transcript::runtime::cancellation::{CancellationSignal, ExecutionCancellation};
        use rustx_transcript::runtime::types::CancellationReason;
        use {
            crate::tools::host::{HostToolDefinition, HostToolDispatcher},
            rustx_transcript::tools::types::{
                ToolCancellationPhase, ToolExecutionStatus, ToolInvocation, ToolInvocationId,
                ToolInvocationMode,
            },
        };
        for order in 0..3 {
            let callbacks = Arc::new(Callbacks::default());
            let client = callbacks.connect();
            let thread = ConversationId::generate();
            callbacks.subscribe_test(&client.id, &thread);
            let attempt = crate::runtime::identity::AttemptId::new("attempt");
            let definition = HostToolDefinition {
                output_schema: None,
                namespace: Some("business".into()),
                name: "lookup".into(),
                description: String::new(),
                permissions: None,
                input_schema: serde_json::json!({"type":"object"}),
            };
            let signal = CancellationSignal::new();
            let cancellation =
                ExecutionCancellation::detached(signal.clone(), CancellationReason::UserRequested);
            let invocation = ToolInvocation {
                id: ToolInvocationId::Agent {
                    call_id: crate::runtime::identity::ToolCallId::new("call"),
                },
                tool_id: crate::runtime::identity::ToolId::new("host-test"),
                tool_name: "host-test".into(),
                mode: ToolInvocationMode::Foreground,
                arguments: serde_json::json!({}),
            };
            let directory = tempfile::tempdir().unwrap();
            let artifacts =
                crate::tools::ArtifactStore::new(thread.clone(), directory.path()).unwrap();
            let mut operation = callbacks.call(
                &artifacts,
                &attempt,
                &definition,
                invocation,
                cancellation,
                None,
            );
            assert!(futures_util::poll!(&mut operation).is_pending());
            let queued = client.messages.lock().await.recv().await.unwrap();
            let ServerMessage::Request(request) = queued.message else {
                panic!()
            };
            if order != 0 {
                assert!(matches!(
                    queued
                        .publication
                        .unwrap()
                        .hand_off("record", |_| std::task::Poll::Ready(
                            Ok::<_, std::io::Error>(())
                        )),
                    super::super::registration::Acceptance::Accepted(_, ())
                ));
            }
            if order == 2 {
                assert!(callbacks.respond(&client.id, reply(request.id.clone(), serde_json::json!({"success":true,"contentItems":[{"type":"inputText","text":"known"}]}))));
            }
            signal.cancel();
            let result = operation.await;
            match order {
                0 => assert!(matches!(
                    result.status,
                    ToolExecutionStatus::Cancelled {
                        phase: ToolCancellationPhase::BeforeStart,
                        ..
                    }
                )),
                1 => assert!(matches!(
                    result.status,
                    ToolExecutionStatus::OutcomeUnknown { .. }
                )),
                2 => assert!(matches!(result.status, ToolExecutionStatus::Success)),
                _ => unreachable!(),
            }
            assert!(!callbacks.respond(
                &client.id,
                reply(
                    request.id,
                    serde_json::json!({"success":true,"contentItems":[]})
                )
            ));
        }
    }

    #[tokio::test]
    async fn slow_clients_are_closed_without_stalling_other_subscribers() {
        let callbacks = Arc::new(Callbacks::default());
        let slow = callbacks.connect();
        let fast = callbacks.connect();
        let thread = ConversationId::generate();
        callbacks.subscribe_test(&slow.id, &thread);
        callbacks.subscribe_test(&fast.id, &thread);
        for _ in 0..=CLIENT_QUEUE {
            let mut ticket = callbacks
                .request(thread.clone(), method(thread.clone()), None)
                .unwrap();
            assert!(matches!(
                fast.messages.lock().await.recv().await.unwrap().message,
                ServerMessage::Request(_)
            ));
            assert!(callbacks.respond(&fast.id, reply(ticket.id.clone(), serde_json::json!({}))));
            (&mut ticket.reply).await.unwrap();
            assert!(matches!(
                fast.messages.lock().await.recv().await.unwrap().message,
                ServerMessage::Resolved { .. }
            ));
        }
        assert!(slow.overloaded.is_cancelled());
        assert!(!fast.overloaded.is_cancelled());
    }
}
