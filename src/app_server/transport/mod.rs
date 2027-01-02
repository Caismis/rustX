//! Bounded byte delivery only. Semantic work belongs to `AppServerConnection`.
use std::{
    io,
    sync::{Arc, Mutex},
    task::Poll,
    time::Duration,
};

use futures_util::{Stream, StreamExt, future::BoxFuture, stream::FuturesUnordered};
use serde::Serialize;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{connection::AppServerConnection, connection::Reply, delivery_access::Publication};

pub(crate) mod auth;
pub mod resources;
pub mod stdio;
pub mod websocket;

/// Maximum UTF-8 JSON bytes in either direction, excluding stdio LF.
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
/// Maximum queued outbound records (plus one being written).
pub const OUTBOUND_MESSAGES: usize = 32;
/// Explicit queued encoded-byte budget; every record is size-checked before
/// insertion, so the existing queue proves both finite dimensions.
///
/// Extra encoded buffers are finite too: this serve task constructs at most
/// one candidate without suspending, the writer owns one record and one
/// selected acceptance copy, and WebSocket owns one Text frame plus its
/// `MAX_MESSAGE_BYTES + 1024` write buffer. Conservatively these add five
/// record bounds plus 1024 bytes. Pending subscription receipts carry one
/// pre-encoded supersession failure (valid 256-byte RPC id and fixed fields,
/// below 2 KiB), adding at most `OUTBOUND_MESSAGES * 2048` bytes. No blocked
/// sender keeps an additional encoded record and no second permit is needed.
pub const OUTBOUND_QUEUE_BYTES: usize = OUTBOUND_MESSAGES * MAX_MESSAGE_BYTES;
/// Maximum concurrently polled semantic requests per physical connection.
pub const IN_FLIGHT_REQUESTS: usize = 18 + super::connection::MAX_ATTACHMENTS;
/// Deadline for each physical write, including flush.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

fn failure(message: &'static str) -> io::Error {
    io::Error::other(message)
}

struct Record(Vec<u8>, usize);
impl io::Write for Record {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.1 - self.0.len() {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "outbound message exceeds limit",
            ));
        }
        let required = self.0.len() + bytes.len();
        if required > self.0.capacity() {
            let capacity = self
                .0
                .capacity()
                .max(8)
                .saturating_mul(2)
                .max(required)
                .min(self.1);
            self.0.reserve_exact(capacity - self.0.len());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) struct Outbound {
    record: String,
    publication: Option<(Publication, bool)>,
    registration: Option<super::registration::Publication>,
    association: Option<super::admission::Association>,
    retirement: Option<Arc<Mutex<bool>>>,
    callback: Option<super::callbacks::Publication>,
    service_emitted: Option<tokio::sync::oneshot::Sender<()>>,
    service_fence: Option<CancellationToken>,
}

impl Outbound {
    fn service(event: super::service_events::Event) -> io::Result<Self> {
        Ok(Self {
            record: serialize_record(&event.notification)?,
            publication: None,
            registration: None,
            association: None,
            retirement: None,
            callback: None,
            service_emitted: Some(event.emitted),
            service_fence: event.fence,
        })
    }

    fn server_message(message: super::callbacks::Queued) -> io::Result<Self> {
        Ok(Self {
            record: serialize_record(&message.message)?,
            publication: None,
            registration: None,
            association: None,
            retirement: None,
            callback: message.publication,
            service_emitted: None,
            service_fence: None,
        })
    }
    pub(crate) fn notification(
        candidate: super::connection::NotificationCandidate,
    ) -> io::Result<Self> {
        let super::connection::NotificationCandidate {
            notification,
            publication: registration,
            pre_encoded,
        } = candidate;
        let encoded = if matches!(
            notification.notification,
            super::protocol::NotificationMethod::Auxiliary { .. }
        ) {
            serialize_control_record_limit(
                &notification,
                crate::runtime::auxiliary::delivery::RESULT_RECORD_BYTES_MAX,
            )
        } else if let Some(pre_encoded) = pre_encoded.as_deref() {
            #[cfg(test)]
            if let Some(result) = notification_fault::maybe_serialize(&notification) {
                result
            } else {
                splice_view_notification(&notification, pre_encoded, MAX_MESSAGE_BYTES)
            }
            #[cfg(not(test))]
            {
                splice_view_notification(&notification, pre_encoded, MAX_MESSAGE_BYTES)
            }
        } else {
            #[cfg(test)]
            {
                notification_fault::serialize(&notification)
            }
            #[cfg(not(test))]
            {
                serialize_control_record_limit(&notification, MAX_MESSAGE_BYTES)
            }
        };
        match encoded {
            Ok(record) => Ok(Outbound {
                record,
                publication: None,
                registration,
                association: None,
                retirement: None,
                callback: None,
                service_emitted: None,
                service_fence: None,
            }),
            Err(error) if error.kind() == io::ErrorKind::FileTooLarge => {
                let (Some((registration_id, target)), Some(registration)) = (
                    match notification.notification {
                        super::protocol::NotificationMethod::View {
                            registration_id,
                            target,
                            ..
                        }
                        | super::protocol::NotificationMethod::ViewDelta {
                            registration_id,
                            target,
                            ..
                        } => Some((registration_id, target)),
                        _ => None,
                    },
                    registration,
                ) else {
                    return Err(error);
                };
                let registration = registration.oversized();
                let notification = super::protocol::Notification {
                    jsonrpc: super::protocol::JsonRpcVersion::V2,
                    notification: super::protocol::NotificationMethod::ObservationUnavailable {
                        registration_id,
                        target,
                        message: "current view exceeds the transport frame limit".into(),
                    },
                };
                Ok(Outbound {
                    record: serialize_envelope_record(&notification)?,
                    publication: None,
                    registration: Some(registration),
                    association: None,
                    retirement: None,
                    callback: None,
                    service_emitted: None,
                    service_fence: None,
                })
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn reply(mut reply: Reply) -> io::Result<Self> {
        let may_have_committed = reply.preserve_outcome();
        let limit = match &reply.response {
            super::protocol::Response::Success(success)
                if matches!(
                    success.result,
                    super::protocol::MethodResult::AuxiliarySubmitted { .. }
                        | super::protocol::MethodResult::AuxiliaryStatus { .. }
                        | super::protocol::MethodResult::AuxiliaryResult { .. }
                        | super::protocol::MethodResult::AuxiliarySubmissionLookup { .. }
                        | super::protocol::MethodResult::AuxiliaryCancelled { .. }
                        | super::protocol::MethodResult::AuxiliaryDiscarded { .. }
                ) =>
            {
                crate::runtime::auxiliary::delivery::RESULT_RECORD_BYTES_MAX
            }
            _ => MAX_MESSAGE_BYTES,
        };
        let (record, success) = match serialize_control_record_limit(&reply.response, limit) {
            Ok(record) => (
                record,
                matches!(reply.response, super::protocol::Response::Success(_)),
            ),
            Err(error) => {
                let id = match &reply.response {
                    super::protocol::Response::Success(response) => Some(response.id.clone()),
                    super::protocol::Response::Failure(response) => response.id.clone(),
                };
                let data = if may_have_committed {
                    super::protocol::ErrorData::OutcomeUnknown
                } else if error.kind() == io::ErrorKind::FileTooLarge {
                    super::protocol::ErrorData::ResponseTooLarge
                } else {
                    super::protocol::ErrorData::ResponseSerializationFailed
                };
                let response = super::rpc_error::failure(
                    id,
                    super::protocol::RpcError {
                        code: -32000,
                        message: "Response could not be encoded within the record budget".into(),
                        data: Some(data),
                    },
                );
                (serialize_envelope_record(&response)?, false)
            }
        };
        Ok(Self {
            record,
            publication: reply.publication.map(|publication| (publication, success)),
            association: reply.association,
            registration: reply.registration,
            retirement: None,
            callback: None,
            service_emitted: None,
            service_fence: None,
        })
    }

    pub(super) fn discarded(&self, cx: &std::task::Context<'_>) -> bool {
        self.service_fence
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
            || self
                .callback
                .as_ref()
                .is_some_and(|callback| callback.discarded(cx))
            || self
                .retirement
                .as_ref()
                .is_some_and(|retired| *retired.lock().expect("carrier retirement"))
            || self
                .registration
                .as_ref()
                .is_some_and(|registration| registration.discarded(cx))
    }

    /// Hands this record to the transport. `accept` is the transport's one
    /// non-suspending acceptance of a record (the stdio pipe taking its first
    /// bytes, tungstenite taking its frame), returning `Pending` when it took
    /// nothing; the adapter calls this again when the transport can accept.
    /// For a delivery response this is the publication linearization point
    /// ([`Publication::poll_hand_off`]): which record is offered is decided
    /// in the same synchronous step, and fixed only once the transport
    /// accepted it. Returns the record as handed over and what `accept`
    /// returned.
    pub(crate) fn poll_hand_off<T>(
        &mut self,
        accept: impl FnOnce(&str) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<(String, Option<T>)>> {
        if self
            .service_fence
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return Poll::Ready(Ok((String::new(), None)));
        }
        let retirement = self.retirement.clone();
        let retired = retirement
            .as_ref()
            .map(|value| value.lock().expect("carrier retirement"));
        if retired.as_deref().is_some_and(|value| *value) {
            drop(self.association.take());
            return Poll::Ready(Ok((String::new(), None)));
        }
        let Self {
            record,
            publication,
            registration,
            association,
            callback,
            ..
        } = self;
        let outcome = if let Some(callback) = callback {
            match callback.hand_off(record, accept) {
                super::registration::Acceptance::Accepted(replacement, value) => Poll::Ready(Ok((
                    replacement.unwrap_or_else(|| std::mem::take(record)),
                    Some(value),
                ))),
                super::registration::Acceptance::Pending => Poll::Pending,
                super::registration::Acceptance::Discarded => {
                    Poll::Ready(Ok((String::new(), None)))
                }
                super::registration::Acceptance::Failed(error) => Poll::Ready(Err(error)),
            }
        } else if let Some(registration) = registration {
            match registration.hand_off(record, accept) {
                super::registration::Acceptance::Accepted(replacement, value) => Poll::Ready(Ok((
                    replacement.unwrap_or_else(|| std::mem::take(record)),
                    Some(value),
                ))),
                super::registration::Acceptance::Pending => Poll::Pending,
                super::registration::Acceptance::Discarded => {
                    Poll::Ready(Ok((String::new(), None)))
                }
                super::registration::Acceptance::Failed(error) => Poll::Ready(Err(error)),
            }
        } else if let Some((publication, success)) = publication {
            publication
                .poll_hand_off(record, *success, accept)
                .map_ok(|(replacement, accepted)| {
                    (
                        replacement.unwrap_or_else(|| std::mem::take(record)),
                        Some(accepted),
                    )
                })
        } else {
            accept(record).map_ok(|accepted| (std::mem::take(record), Some(accepted)))
        };
        if matches!(outcome, Poll::Ready(Ok(_))) {
            drop(association.take());
            if let Some(emitted) = self.service_emitted.take() {
                let _ = emitted.send(());
            }
        }
        outcome
    }
}

/// The writer's only source of records, in order. Each adapter hands a
/// record to its transport with [`Outbound::poll_hand_off`] only once every
/// earlier record has been fully written (stdio) or flushed to the socket
/// (WebSocket), so backpressure from an earlier record leaves later delivery
/// responses undecided.
pub(super) struct Outgoing {
    receiver: mpsc::Receiver<Outbound>,
    retirement: Arc<Mutex<bool>>,
    #[cfg(test)]
    enqueued: tokio::sync::watch::Receiver<bool>,
}
impl Outgoing {
    pub(super) async fn next(&mut self) -> Option<Outbound> {
        if *self.retirement.lock().expect("carrier retirement") {
            self.receiver.close();
            while self.receiver.try_recv().is_ok() {}
            return None;
        }
        let mut outbound = self.receiver.recv().await?;
        outbound.retirement = Some(Arc::clone(&self.retirement));
        Some(outbound)
    }
}

#[cfg(test)]
fn enqueue(sender: &mpsc::Sender<Outbound>, value: &impl Serialize) -> io::Result<()> {
    send(
        sender,
        Outbound {
            record: serialize_record(value)?,
            publication: None,
            association: None,
            registration: None,
            retirement: None,
            callback: None,
            service_emitted: None,
            service_fence: None,
        },
    )
}

#[derive(Clone)]
struct Outbox {
    sender: mpsc::Sender<Outbound>,
    #[cfg(test)]
    enqueued: tokio::sync::watch::Sender<bool>,
}
impl Outbox {
    fn new(sender: mpsc::Sender<Outbound>) -> Self {
        Self {
            sender,
            #[cfg(test)]
            enqueued: tokio::sync::watch::channel(false).0,
        }
    }
    #[cfg_attr(
        not(test),
        allow(
            clippy::unused_self,
            reason = "the queue owner carries the test-only exact enqueue watch"
        )
    )]
    fn send(&self, permit: mpsc::Permit<'_, Outbound>, outbound: Outbound) {
        #[cfg(feature = "issue-387-profile")]
        crate::session_cost::OUTBOUND_PEAK.fetch_max(
            self.sender.max_capacity() - self.sender.capacity(),
            std::sync::atomic::Ordering::Relaxed,
        );
        permit.send(outbound);
        #[cfg(test)]
        self.enqueued.send_modify(|_| {});
    }
    #[cfg_attr(
        not(test),
        allow(
            clippy::unused_self,
            reason = "the queue owner signals its test-only post-close watch"
        )
    )]
    fn retire(&self, retirement: &Mutex<bool>, close: impl FnOnce()) {
        *retirement.lock().expect("carrier retirement") = true;
        close();
        #[cfg(test)]
        self.enqueued.send_replace(true);
    }
}

async fn enqueue_notification(sender: &Outbox, connection: &AppServerConnection) -> io::Result<()> {
    let permit = sender
        .sender
        .reserve()
        .await
        .map_err(|_| failure("outbound writer closed"))?;
    let outbound = tokio::select! {
        candidate = connection.next_notification_candidate() => Outbound::notification(candidate)?,
        event = connection.service_events.next() => Outbound::service(event)?,
    };
    sender.send(permit, outbound);
    Ok(())
}

async fn enqueue_server_message(
    sender: &Outbox,
    connection: &AppServerConnection,
) -> io::Result<()> {
    connection.callback_ready().await;
    let permit = sender
        .sender
        .reserve()
        .await
        .map_err(|_| failure("outbound writer closed"))?;
    let Some(message) = connection.next_callback().await else {
        return std::future::pending().await;
    };
    sender.send(permit, Outbound::server_message(message)?);
    Ok(())
}

async fn enqueue_reply(sender: &Outbox, reply: Reply) -> io::Result<()> {
    let permit = tokio::time::timeout(WRITE_TIMEOUT, sender.sender.reserve())
        .await
        .map_err(|_| failure("outbound capacity deadline exceeded"))?
        .map_err(|_| failure("outbound writer closed"))?;
    sender.send(permit, Outbound::reply(reply)?);
    Ok(())
}

async fn resolve_and_enqueue(
    sender: Outbox,
    work: BoxFuture<'static, Option<Reply>>,
) -> io::Result<()> {
    if let Some(reply) = work.await {
        enqueue_reply(&sender, reply).await?;
    }
    Ok(())
}

#[cfg(test)]
fn send(sender: &mpsc::Sender<Outbound>, outbound: Outbound) -> io::Result<()> {
    sender
        .try_send(outbound)
        .map_err(|_| failure("outbound capacity exhausted"))
}

fn serialize_envelope_record(value: &impl super::wire::Envelope) -> io::Result<String> {
    serialize_record(&super::wire::bounded_envelope(value))
}

#[cfg(test)]
pub(crate) fn view_notification_work(
    view: &std::sync::Arc<crate::session_view::checkpoint::ViewCheckpoint>,
) -> (usize, usize) {
    use super::protocol::{AttachmentTarget, JsonRpcVersion, Notification, NotificationMethod};
    let notification = Notification {
        jsonrpc: JsonRpcVersion::V2,
        notification: NotificationMethod::View {
            registration_id: "turn-work-registration".into(),
            target: AttachmentTarget {
                node_id: crate::local_runtime::session::SessionNodeId::new(
                    "node_00000000-0000-7000-8000-000000000001",
                ),
                session_id: crate::local_runtime::session::SessionId::new(
                    "ses_00000000-0000-7000-8000-000000000001",
                ),
                conversation_id: crate::runtime::identity::ConversationId::new(
                    "conv_00000000-0000-7000-8000-000000000001",
                ),
                runtime_incarnation: serde_json::from_str("1").unwrap(),
                attachment_id: crate::session_view::types::AttachmentId::new("turn-work"),
            },
            view: view.clone(),
        },
    };
    super::wire::take_native_passes();
    let record = serialize_control_record_limit(&notification, MAX_MESSAGE_BYTES).unwrap();
    assert_eq!(super::wire::take_native_passes(), 1);
    let value: serde_json::Value = serde_json::from_str(&record).unwrap();
    let payload_bytes = serde_json::to_vec(&value["params"]["view"]).unwrap().len();
    (record.len(), payload_bytes)
}

fn serialize_control_record_limit(
    value: &(impl super::wire::Envelope + Serialize),
    limit: usize,
) -> io::Result<String> {
    match serialize_record_limit(&super::wire::bounded_envelope(value), limit) {
        Ok(record) => Ok(record),
        Err(_) => serialize_record_limit(value, limit),
    }
}

pub(super) fn splice_view_notification(
    notification: &super::protocol::Notification,
    pre_encoded: &str,
    limit: usize,
) -> io::Result<String> {
    use io::Write as _;
    let (method, field, registration_id, target) = match &notification.notification {
        super::protocol::NotificationMethod::View {
            registration_id,
            target,
            ..
        } => ("session/view", "view", registration_id.as_str(), target),
        super::protocol::NotificationMethod::ViewDelta {
            registration_id,
            target,
            ..
        } => ("session/delta", "delta", registration_id.as_str(), target),
        _ => return serialize_control_record_limit(notification, limit),
    };
    let mut prefix = Vec::with_capacity(256);
    write!(
        prefix,
        r#"{{"jsonrpc":"2.0","method":"{method}","params":{{"registration_id":"#
    )?;
    serde_json::to_writer(&mut prefix, registration_id).map_err(|error| {
        io::Error::new(
            error.io_error_kind().unwrap_or(io::ErrorKind::InvalidData),
            error,
        )
    })?;
    prefix.extend_from_slice(br#","target":"#);
    serde_json::to_writer(&mut prefix, &super::wire::bounded_target(target)).map_err(|error| {
        io::Error::new(
            error.io_error_kind().unwrap_or(io::ErrorKind::InvalidData),
            error,
        )
    })?;
    write!(prefix, r#","{field}":"#)?;
    let total = prefix
        .len()
        .saturating_add(pre_encoded.len())
        .saturating_add(2);
    if total > limit {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "outbound message exceeds limit",
        ));
    }
    #[cfg(feature = "issue-387-profile")]
    crate::session_cost::ENCODES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut record = String::with_capacity(total);
    record.push_str(
        std::str::from_utf8(&prefix).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
    );
    record.push_str(pre_encoded);
    record.push_str("}}");
    Ok(record)
}

pub(super) fn serialize_record(value: &impl Serialize) -> io::Result<String> {
    serialize_record_limit(value, MAX_MESSAGE_BYTES)
}
fn serialize_record_limit(value: &impl Serialize, limit: usize) -> io::Result<String> {
    #[cfg(feature = "issue-387-profile")]
    crate::session_cost::ENCODES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut record = Record(Vec::new(), limit);
    serde_json::to_writer(&mut record, value).map_err(|error| {
        let kind = if error.io_error_kind() == Some(io::ErrorKind::FileTooLarge)
            || error.to_string() == "native record exceeds limit"
        {
            io::ErrorKind::FileTooLarge
        } else {
            io::ErrorKind::InvalidData
        };
        io::Error::new(kind, error)
    })?;
    String::from_utf8(record.0).map_err(io::Error::other)
}

#[cfg(test)]
pub(crate) mod notification_fault {
    use super::*;
    use std::{
        collections::HashMap,
        sync::{
            Mutex, OnceLock,
            atomic::{AtomicBool, Ordering},
        },
    };
    struct Fault {
        limit: usize,
        fired: Arc<AtomicBool>,
    }
    fn faults() -> &'static Mutex<HashMap<String, Fault>> {
        static FAULTS: OnceLock<Mutex<HashMap<String, Fault>>> = OnceLock::new();
        FAULTS.get_or_init(Mutex::default)
    }
    pub(crate) struct Guard {
        registration: String,
        fired: Arc<AtomicBool>,
    }
    impl Guard {
        pub(crate) fn fired(&self) -> bool {
            self.fired.load(Ordering::SeqCst)
        }
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            faults().lock().unwrap().remove(&self.registration);
        }
    }
    pub(crate) fn once(registration: &str, limit: usize) -> Guard {
        assert!(limit > 0 && limit < MAX_MESSAGE_BYTES);
        let fired = Arc::new(AtomicBool::new(false));
        assert!(
            faults()
                .lock()
                .unwrap()
                .insert(
                    registration.into(),
                    Fault {
                        limit,
                        fired: fired.clone()
                    }
                )
                .is_none()
        );
        Guard {
            registration: registration.into(),
            fired,
        }
    }
    struct Budget<'a> {
        inner: &'a mut Record,
        remaining: usize,
    }
    impl io::Write for Budget<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() > self.remaining {
                return Err(io::Error::new(
                    io::ErrorKind::FileTooLarge,
                    "notification fault budget",
                ));
            }
            let written = self.inner.write(bytes)?;
            self.remaining -= written;
            Ok(written)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }
    pub(super) fn maybe_serialize(
        notification: &super::super::protocol::Notification,
    ) -> Option<io::Result<String>> {
        let (registration_id, canonical_user) = match &notification.notification {
            super::super::protocol::NotificationMethod::View {
                registration_id,
                view,
                ..
            } => (
                registration_id,
                view.snapshot.messages.iter().any(|message| {
                    matches!(message, rustx_transcript::message::types::MessageBlock::User(user) if user.kind == rustx_transcript::message::types::InboundKind::Message)
                }) || view
                    .snapshot
                    .message_descriptors
                    .iter()
                    .any(|descriptor| descriptor.role == "user" && descriptor.kind == "message"),
            ),
            super::super::protocol::NotificationMethod::ViewDelta {
                registration_id,
                delta,
                ..
            } => (
                registration_id,
                delta.snapshot.as_ref().is_some_and(|snapshot| {
                    let msg_user = match &snapshot.messages {
                        Some(crate::session_view::delta::MessagesPatch::Replace { items })
                        | Some(crate::session_view::delta::MessagesPatch::Shift {
                            append: items,
                            ..
                        }) => items.iter().any(|message| {
                            matches!(message, rustx_transcript::message::types::MessageBlock::User(user) if user.kind == rustx_transcript::message::types::InboundKind::Message)
                        }),
                        _ => false,
                    };
                    let desc_user = match &snapshot.message_descriptors {
                        Some(crate::session_view::delta::DescriptorsPatch::Replace { items })
                        | Some(crate::session_view::delta::DescriptorsPatch::Shift {
                            append: items,
                            ..
                        }) => items.iter().any(|descriptor| {
                            descriptor.role == "user" && descriptor.kind == "message"
                        }),
                        None => false,
                    };
                    msg_user || desc_user
                }),
            ),
            _ => return None,
        };
        if !canonical_user {
            return None;
        }
        let fault = faults().lock().unwrap().remove(registration_id)?;
        fault.fired.store(true, Ordering::SeqCst);
        let mut record = Record(Vec::new(), MAX_MESSAGE_BYTES);
        let res = serde_json::to_writer(
            &mut Budget {
                inner: &mut record,
                remaining: fault.limit,
            },
            &super::super::wire::bounded_envelope(notification),
        )
        .map_err(|error| {
            io::Error::new(
                error.io_error_kind().unwrap_or(io::ErrorKind::InvalidData),
                error,
            )
        });
        Some(res.and_then(|()| String::from_utf8(record.0).map_err(io::Error::other)))
    }
    pub(super) fn serialize(
        notification: &super::super::protocol::Notification,
    ) -> io::Result<String> {
        maybe_serialize(notification)
            .unwrap_or_else(|| serialize_control_record_limit(notification, MAX_MESSAGE_BYTES))
    }
}

struct Detach(Arc<AppServerConnection>);
impl Drop for Detach {
    fn drop(&mut self) {
        self.0.close();
    }
}

#[allow(clippy::too_many_lines)]
async fn serve<S, W, F>(
    connection: Arc<AppServerConnection>,
    incoming: S,
    writer: W,
    shutdown: CancellationToken,
) -> io::Result<()>
where
    S: Stream<Item = io::Result<String>> + Send,
    W: FnOnce(Outgoing) -> F,
    F: Future<Output = io::Result<()>>,
{
    let _detach = Detach(connection.clone());
    let (sender, receiver) = mpsc::channel(OUTBOUND_MESSAGES);
    let outgoing = Outbox::new(sender);
    let retirement = Arc::new(Mutex::new(false));
    let write = writer(Outgoing {
        receiver,
        retirement: Arc::clone(&retirement),
        #[cfg(test)]
        enqueued: outgoing.enqueued.subscribe(),
    });
    tokio::pin!(incoming, write);
    let mut requests: FuturesUnordered<BoxFuture<'static, io::Result<()>>> =
        FuturesUnordered::new();
    // Invalid/unadmitted input may produce one reply outside the fifty
    // admitted requests. Retain only that reply, then backpressure input.
    let mut immediate: Option<BoxFuture<'static, io::Result<()>>> = None;
    let mut observation_turn = false;
    let error = loop {
        tokio::select! {
            biased;
            () = shutdown.cancelled() => {
                outgoing.retire(&retirement, || {
                    connection.close_environment();
                    if connection.server_draining() {
                        connection.revoke_delivery_access();
                    } else {
                        connection.close();
                    }
                });
                drop(requests);
                drop(immediate);
                drop(outgoing);
                return write.await;
            },
            () = connection.callback_overloaded() => { break failure("slow callback consumer"); },
            () = connection.service_events.overloaded.cancelled() => { break failure("slow environment consumer"); },
            result = &mut write => return result,
            result = async { immediate.as_mut().expect("pending immediate reply").await }, if immediate.is_some() => {
                immediate = None;
                if let Err(error) = result { break error; }
                observation_turn = true;
            }
            result = enqueue_server_message(&outgoing, &connection), if observation_turn => {
                observation_turn = false;
                if let Err(error) = result { break error; }
            },
            result = enqueue_notification(&outgoing, &connection), if observation_turn => {
                if let Err(error) = result { break error; }
                observation_turn = false;
            }
            response = requests.next(), if !requests.is_empty() => {
                if let Some(Err(error)) = response { break error; }
                observation_turn = true;
            }
            record = incoming.next(), if immediate.is_none() => {
                let Some(record) = record else {
                    // Input EOF is not an output I/O failure. A Stdio record
                    // whose first bytes were accepted must still finish its
                    // bytes and delimiter; retire unaccepted observations now.
                    outgoing.retire(&retirement, || connection.close());
                    drop(requests);
                    drop(immediate);
                    drop(outgoing);
                    return write.await;
                };
                let record = match record {
                    Ok(record) if record.len() <= MAX_MESSAGE_BYTES => record,
                    other => {
                        let error = other.err().unwrap_or_else(|| failure("inbound message exceeds limit"));
                        outgoing.retire(&retirement, || connection.close());
                        drop(requests);
                        drop(immediate);
                        drop(outgoing);
                        write.await?;
                        return Err(error);
                    }
                };
                match connection.prepare_json(&record) {
                    super::connection::Prepared::Ready(Some(reply)) => {
                        let sender = outgoing.clone();
                        immediate = Some(Box::pin(async move { enqueue_reply(&sender, *reply).await }));
                    },
                    super::connection::Prepared::Ready(None) => {},
                    super::connection::Prepared::Pending(work) => {
                        requests.push(Box::pin(resolve_and_enqueue(outgoing.clone(), work)));
                    },
                }
                observation_turn = true;
            }
            result = enqueue_server_message(&outgoing, &connection) => {
                if let Err(error) = result { break error; }
            },
            result = enqueue_notification(&outgoing, &connection), if !observation_turn => {
                if let Err(error) = result { break error; }
                observation_turn = false;
            }
        }
    };
    // Encoding/queue deadline failure retires the carrier just like input EOF. It is
    // not proof of a physical output failure: an already accepted record still
    // owns its exact remainder and delimiter, within the writer's deadline.
    outgoing.retire(&retirement, || {
        if connection.server_draining() {
            connection.revoke_delivery_access();
        } else {
            connection.close();
        }
    });
    drop(requests);
    drop(immediate);
    drop(outgoing);
    write.await?;
    Err(error)
}

#[cfg(test)]
pub(crate) struct ControlledOutgoing(Outgoing);
#[cfg(test)]
impl ControlledOutgoing {
    pub(crate) fn retirement_watch(&self) -> RetirementWatch {
        RetirementWatch {
            changed: self.0.enqueued.clone(),
        }
    }
    pub(crate) async fn wait_full(&mut self) {
        loop {
            self.0.enqueued.borrow_and_update();
            if self.0.receiver.len() == OUTBOUND_MESSAGES {
                return;
            }
            self.0
                .enqueued
                .changed()
                .await
                .expect("live outbound queue");
        }
    }
    pub(crate) async fn next(&mut self) -> Option<Outbound> {
        self.0.next().await
    }
}

#[cfg(test)]
pub(crate) struct RetirementWatch {
    changed: tokio::sync::watch::Receiver<bool>,
}
#[cfg(test)]
impl RetirementWatch {
    pub(crate) async fn retired(&mut self) {
        self.changed
            .wait_for(|closed| *closed)
            .await
            .expect("live retirement owner");
    }
}

#[cfg(test)]
pub(crate) async fn serve_for_test<S, W, F>(
    connection: Arc<AppServerConnection>,
    incoming: S,
    writer: W,
    shutdown: CancellationToken,
) -> io::Result<()>
where
    S: Stream<Item = io::Result<String>> + Send,
    W: FnOnce(ControlledOutgoing) -> F,
    F: Future<Output = io::Result<()>>,
{
    serve(
        connection,
        incoming,
        |outgoing| writer(ControlledOutgoing(outgoing)),
        shutdown,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_server::protocol::*;

    fn response(data: String) -> Response {
        Response::Success(Box::new(Success {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::String("correlation".into()),
            result: MethodResult::ArtifactBytes { data, page: None },
        }))
    }

    #[test]
    fn bounded_transport_encodes_once_with_identical_wire_bytes() {
        let value = response("é\n\"\\".into());
        crate::app_server::wire::take_native_passes();
        let public = serialize_record(&value).unwrap();
        assert_eq!(crate::app_server::wire::take_native_passes(), 2);
        let transport = serialize_envelope_record(&value).unwrap();
        assert_eq!(crate::app_server::wire::take_native_passes(), 1);
        assert_eq!(transport, public);
    }

    #[test]
    fn control_records_encode_success_once_and_preserve_wire_bytes() {
        for size in [8, 64, 512] {
            let value = response("é\n\"\\".repeat(size));
            crate::app_server::wire::take_native_passes();
            let original = serialize_record_limit(&value, MAX_MESSAGE_BYTES).unwrap();
            assert_eq!(crate::app_server::wire::take_native_passes(), 2);
            let actual = serialize_control_record_limit(&value, MAX_MESSAGE_BYTES).unwrap();
            assert_eq!(crate::app_server::wire::take_native_passes(), 1);
            assert_eq!(actual, original);
            let outbound = Outbound::reply(Reply {
                response: value,
                publication: None,
                association: None,
                registration: None,
                may_have_committed: false,
            })
            .unwrap();
            assert_eq!(crate::app_server::wire::take_native_passes(), 1);
            assert_eq!(outbound.record, original);
        }
        let notification = Notification {
            jsonrpc: JsonRpcVersion::V2,
            notification: NotificationMethod::ScheduleChanged {},
        };
        let expected = serialize_record_limit(&notification, MAX_MESSAGE_BYTES).unwrap();
        crate::app_server::wire::take_native_passes();
        let outbound = Outbound::notification(super::super::connection::NotificationCandidate {
            notification,
            publication: None,
            pre_encoded: None,
        })
        .unwrap();
        assert_eq!(crate::app_server::wire::take_native_passes(), 1);
        assert_eq!(outbound.record, expected);
    }

    #[test]
    fn control_record_failure_preserves_native_size_and_numeric_error_order() {
        for size in [8, MAX_MESSAGE_BYTES] {
            let value = Response::Success(Box::new(Success {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::Integer(i64::MAX),
                result: MethodResult::ArtifactBytes {
                    page: None,
                    data: "x".repeat(size),
                },
            }));
            let original = serialize_record_limit(&value, MAX_MESSAGE_BYTES).unwrap_err();
            let actual = serialize_control_record_limit(&value, MAX_MESSAGE_BYTES).unwrap_err();
            assert_eq!(actual.kind(), original.kind());
            assert_eq!(actual.to_string(), original.to_string());
            assert_eq!(
                original.kind(),
                if size == MAX_MESSAGE_BYTES {
                    io::ErrorKind::FileTooLarge
                } else {
                    io::ErrorKind::InvalidData
                }
            );
        }
    }

    #[test]
    fn t01_complete_envelope_exact_byte_limit_and_one_byte_overflow() {
        let overhead = serialize_record(&response(String::new())).unwrap().len();
        let prefix = "é\n\"\\";
        let prefix_bytes = serde_json::to_string(prefix).unwrap().len() - 2;
        let content = format!(
            "{prefix}{}",
            "x".repeat(MAX_MESSAGE_BYTES - overhead - prefix_bytes)
        );
        assert_eq!(
            serialize_record(&response(content.clone())).unwrap().len(),
            MAX_MESSAGE_BYTES
        );
        assert_eq!(
            serialize_record(&response(format!("{content}x")))
                .unwrap_err()
                .kind(),
            io::ErrorKind::FileTooLarge
        );
        assert_eq!(
            serialize_envelope_record(&response(content.clone()))
                .unwrap()
                .len(),
            MAX_MESSAGE_BYTES
        );
        assert_eq!(
            serialize_envelope_record(&response(format!("{content}x")))
                .unwrap_err()
                .kind(),
            io::ErrorKind::FileTooLarge
        );
    }

    #[test]
    fn t01_oversized_response_substitution_is_correlated_bounded_and_not_io_failure() {
        struct Invalid;
        impl Serialize for Invalid {
            fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("invalid source encoding"))
            }
        }
        for may_have_committed in [false, true] {
            let outbound = Outbound::reply(Reply {
                response: response("\n".repeat(MAX_MESSAGE_BYTES)),
                publication: None,
                association: None,
                registration: None,
                may_have_committed,
            })
            .unwrap();
            assert!(outbound.record.len() < 1024);
            let Response::Failure(failure) = serde_json::from_str(&outbound.record).unwrap() else {
                panic!("bounded failure")
            };
            assert_eq!(failure.id, Some(RequestId::String("correlation".into())));
            assert_eq!(
                failure.error.data,
                Some(if may_have_committed {
                    ErrorData::OutcomeUnknown
                } else {
                    ErrorData::ResponseTooLarge
                })
            );
        }
        assert_eq!(
            serialize_record(&Invalid).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn uncertain_failure_encoding_overflow_cannot_become_non_admission() {
        for data in [
            ErrorData::OutcomeUnknown,
            ErrorData::CommittedDurabilityUncertain,
        ] {
            let response = crate::app_server::rpc_error::failure(
                Some(RequestId::String("uncertain".into())),
                RpcError {
                    code: -32000,
                    message: "x".repeat(MAX_MESSAGE_BYTES),
                    data: Some(data),
                },
            );
            let outbound = Outbound::reply(Reply {
                response,
                publication: None,
                association: None,
                registration: None,
                may_have_committed: false,
            })
            .unwrap();
            let Response::Failure(failure) = serde_json::from_str(&outbound.record).unwrap() else {
                panic!("bounded uncertain failure")
            };
            assert!(outbound.record.len() < 1024);
            assert_eq!(failure.id, Some(RequestId::String("uncertain".into())));
            assert_eq!(failure.error.data, Some(ErrorData::OutcomeUnknown));
        }
    }

    #[test]
    fn t20_response_acceptance_releases_association_before_flush_and_fences_physical_cleanup() {
        let table = Arc::new(crate::app_server::admission::Associations::default());
        let id = RequestId::String("correlation".into());
        let owner = table.admit(&id, &Method::ServerInfo {}).unwrap();
        let physical = owner.clone();
        let mut outbound = Outbound::reply(Reply {
            response: response("bounded".into()),
            publication: None,
            registration: None,
            association: Some(owner),
            may_have_committed: false,
        })
        .unwrap();
        assert!(outbound.poll_hand_off::<()>(|_| Poll::Pending).is_pending());
        assert!(outbound.association.is_some());
        assert!(matches!(
            table.admit(&id, &Method::ServerInfo {}),
            Err(ErrorData::DuplicateRequestId)
        ));
        let Poll::Ready(Ok((record, Some(())))) = outbound.poll_hand_off(|_| Poll::Ready(Ok(())))
        else {
            panic!("bounded response was not accepted");
        };
        assert_ne!(record, "");
        assert!(outbound.association.is_none());
        assert!(
            matches!(
                table.admit(&id, &Method::ServerInfo {}),
                Err(ErrorData::DuplicateRequestId)
            ),
            "physically ongoing work still owns capacity"
        );
        drop(physical);
        let successor = table.admit(&id, &Method::ServerInfo {}).unwrap();
        drop(outbound);
        assert!(
            matches!(
                table.admit(&id, &Method::ServerInfo {}),
                Err(ErrorData::DuplicateRequestId)
            ),
            "old record cleanup cannot erase its successor"
        );
        drop(successor);
        assert!(table.admit(&id, &Method::ServerInfo {}).is_ok());
    }
    #[test]
    fn t20_complete_record_candidate_capacity_obeys_the_physical_byte_budget() {
        let value = serde_json::json!({
            "jsonrpc": "2.0",
            "id": "bounded-candidate",
            "result": { "body": "x".repeat(600_000), "items": (0..30_000).collect::<Vec<u32>>() },
        });
        let mut record = Record(Vec::new(), MAX_MESSAGE_BYTES);
        serde_json::to_writer(&mut record, &value).unwrap();
        assert!(record.0.len() < MAX_MESSAGE_BYTES);
        assert!(record.0.capacity() <= MAX_MESSAGE_BYTES);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&record.0).unwrap(),
            value
        );
        let rest = MAX_MESSAGE_BYTES - record.0.len();
        std::io::Write::write_all(&mut record, &vec![b' '; rest]).unwrap();
        let capacity = record.0.capacity();
        assert_eq!(record.0.len(), MAX_MESSAGE_BYTES);
        assert!(capacity <= MAX_MESSAGE_BYTES);
        assert!(std::io::Write::write_all(&mut record, b" ").is_err());
        assert_eq!(
            record.0.capacity(),
            capacity,
            "refused bytes allocate nothing"
        );
        assert_eq!(record.0.len(), MAX_MESSAGE_BYTES);
    }

    #[test]
    fn spliced_view_and_delta_match_wire_serialization_and_enforce_limit() {
        use super::super::protocol::{
            AttachmentTarget, JsonRpcVersion, Notification, NotificationMethod,
        };
        let target = AttachmentTarget {
            node_id: crate::local_runtime::session::SessionNodeId::new(
                "node_00000000-0000-7000-8000-000000000001",
            ),
            session_id: crate::local_runtime::session::SessionId::new(
                "ses_00000000-0000-7000-8000-000000000001",
            ),
            conversation_id: crate::runtime::identity::ConversationId::new(
                "conv_00000000-0000-7000-8000-000000000001",
            ),
            runtime_incarnation: serde_json::from_str(&u64::MAX.to_string()).unwrap(),
            attachment_id: crate::session_view::types::AttachmentId::new("att-\"quoted\""),
        };
        let mut view = crate::session_view::projection::LiveProjection::new(
            target.conversation_id.clone(),
            Vec::new(),
            crate::observation::capability_source::CapabilityView {
                revision: crate::runtime::identity::CapabilityRevision::new(u64::MAX),
                tools: Vec::new(),
                available_tools: Vec::new(),
                skills: Vec::new(),
                sources: Vec::new(),
            },
            None,
        )
        .checkpoint_candidate()
        .unwrap();
        view.cursor = crate::session_view::ViewCursor::new(u64::MAX);
        view.read_cut.through = u64::MAX;
        let encoded_view = super::super::wire::encode_view_checkpoint(&view).unwrap();
        let view_notification = Notification {
            jsonrpc: JsonRpcVersion::V2,
            notification: NotificationMethod::View {
                registration_id: "reg-\"1\"".into(),
                target: target.clone(),
                view: Arc::new(view),
            },
        };
        let spliced_view =
            splice_view_notification(&view_notification, &encoded_view, MAX_MESSAGE_BYTES).unwrap();
        let expected_view =
            serialize_control_record_limit(&view_notification, MAX_MESSAGE_BYTES).unwrap();
        assert_eq!(spliced_view, expected_view);
        let decoded_view: Notification = serde_json::from_str(&spliced_view).unwrap();
        assert_eq!(decoded_view, view_notification);

        let delta = crate::session_view::delta::ViewDelta {
            base_cursor: crate::session_view::ViewCursor::new(u64::MAX - 1),
            cursor: crate::session_view::ViewCursor::new(u64::MAX),
            content: None,
            collections: Some(crate::session_view::delta::CollectionsPatch::Patch {
                remove: Vec::new(),
                upsert: vec![crate::session_view::delta::CollectionFrontierPatch {
                    domain: "messages".into(),
                    revision: Some(u64::MAX),
                    total: Some(1),
                    loaded: Some(1),
                    next_offset: Some(crate::session_view::delta::OptionPatch::Clear),
                }],
            }),
            read_cut: Some(crate::session_view::delta::ViewSourcesPatch::Patch {
                through: Some(u64::MAX),
                canonical_foreground: None,
                live: None,
                source_cut: None,
                domain_revisions_remove: Vec::new(),
                domain_revisions_upsert: [("attempt".to_owned(), u64::MAX)].into_iter().collect(),
                collection_cuts_remove: Vec::new(),
                collection_cuts_upsert: std::collections::BTreeMap::new(),
            }),
            snapshot: None,
        };
        let encoded_delta = super::super::wire::encode_view_delta(&delta).unwrap();
        let delta_notification = Notification {
            jsonrpc: JsonRpcVersion::V2,
            notification: NotificationMethod::ViewDelta {
                registration_id: "reg-\"1\"".into(),
                target,
                delta: Arc::new(delta),
            },
        };
        let spliced_delta =
            splice_view_notification(&delta_notification, &encoded_delta, MAX_MESSAGE_BYTES)
                .unwrap();
        let expected_delta =
            serialize_control_record_limit(&delta_notification, MAX_MESSAGE_BYTES).unwrap();
        assert_eq!(spliced_delta, expected_delta);
        let decoded_delta: Notification = serde_json::from_str(&spliced_delta).unwrap();
        assert_eq!(decoded_delta, delta_notification);

        // O(1) limit enforcement rejects oversized splice cleanly with FileTooLarge.
        let err =
            splice_view_notification(&delta_notification, &encoded_delta, spliced_delta.len() - 1)
                .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::FileTooLarge);
        assert!(
            splice_view_notification(&delta_notification, &encoded_delta, spliced_delta.len())
                .is_ok()
        );
    }

    fn pending_reply() -> Reply {
        Reply {
            response: response("bounded".into()),
            publication: None,
            association: None,
            may_have_committed: false,
            registration: None,
        }
    }

    #[tokio::test]
    async fn transient_outbound_saturation_waits_for_capacity_without_encoding_another_record() {
        let (sender, mut receiver) = mpsc::channel(OUTBOUND_MESSAGES);
        for _ in 0..OUTBOUND_MESSAGES {
            enqueue(&sender, &0).unwrap();
        }
        let outgoing = Outbox::new(sender.clone());
        let pending = enqueue_reply(&outgoing, pending_reply());
        tokio::pin!(pending);
        assert!(futures_util::poll!(&mut pending).is_pending());
        assert_eq!(receiver.len(), OUTBOUND_MESSAGES);
        receiver.recv().await.unwrap();
        pending.await.unwrap();
        assert_eq!(receiver.len(), OUTBOUND_MESSAGES);
        for _ in 1..OUTBOUND_MESSAGES {
            assert_eq!(receiver.recv().await.unwrap().record, "0");
        }
        let record = receiver.recv().await.unwrap().record;
        let Response::Success(reply) = serde_json::from_str(&record).unwrap() else {
            panic!("the original correlated response must survive saturation");
        };
        assert_eq!(reply.id, RequestId::String("correlation".into()));
    }

    #[tokio::test(start_paused = true)]
    async fn sustained_outbound_saturation_keeps_one_absolute_wait_deadline() {
        let (sender, receiver) = mpsc::channel(OUTBOUND_MESSAGES);
        for _ in 0..OUTBOUND_MESSAGES {
            enqueue(&sender, &0).unwrap();
        }
        let outgoing = Outbox::new(sender.clone());
        let pending = enqueue_reply(&outgoing, pending_reply());
        tokio::pin!(pending);
        assert!(futures_util::poll!(&mut pending).is_pending());
        for _ in 0..9 {
            tokio::time::advance(Duration::from_secs(1)).await;
            assert!(futures_util::poll!(&mut pending).is_pending());
        }
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(
            pending.await.unwrap_err().to_string(),
            "outbound capacity deadline exceeded"
        );
        assert_eq!(receiver.len(), OUTBOUND_MESSAGES);
    }

    #[test]
    fn outbound_exact_capacity_and_encoded_size_fail_closed() {
        let (sender, mut receiver) = mpsc::channel(OUTBOUND_MESSAGES);
        for _ in 0..OUTBOUND_MESSAGES {
            enqueue(&sender, &0).unwrap();
        }
        assert!(enqueue(&sender, &0).is_err());
        assert_eq!(receiver.len(), OUTBOUND_MESSAGES);
        assert_eq!(receiver.try_recv().unwrap().record, "0");
        enqueue(&sender, &0).unwrap();
        let mut record = Record(Vec::new(), MAX_MESSAGE_BYTES);
        std::io::Write::write_all(&mut record, &vec![0; MAX_MESSAGE_BYTES]).unwrap();
        assert!(std::io::Write::write_all(&mut record, &[0]).is_err());
        assert_eq!(record.0.len(), MAX_MESSAGE_BYTES);
    }
}

#[cfg(test)]
mod service_event_tests {
    use super::*;
    fn hint() -> crate::app_server::protocol::NotificationMethod {
        crate::app_server::protocol::NotificationMethod::FsChanged(
            crate::app_server::filesystem::Changed {
                watch_id: "same".into(),
                changed_paths: Vec::new(),
                resync_required: true,
                retired: false,
            },
        )
    }
    #[tokio::test]
    async fn output_receipt_waits_for_physical_acceptance() {
        let events = crate::app_server::service_events::Events::default();
        let mut receipt = events.emit(hint()).unwrap();
        let mut outbound = Outbound::service(events.next().await).unwrap();
        assert!(matches!(
            receipt.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        assert!(outbound.poll_hand_off::<()>(|_| Poll::Pending).is_pending());
        assert!(matches!(
            receipt.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        assert!(outbound.poll_hand_off(|_| Poll::Ready(Ok(()))).is_ready());
        receipt.await.unwrap();
    }
    #[tokio::test]
    async fn unwatch_discards_queued_old_incarnations_and_queue_is_finite() {
        let events = crate::app_server::service_events::Events::default();
        let stop = CancellationToken::new();
        let receipt = events.emit_fenced(hint(), Some(stop.clone())).unwrap();
        let mut outbound = Outbound::service(events.next().await).unwrap();
        stop.cancel();
        assert!(
            matches!(outbound.poll_hand_off::<()>(|_|panic!("retired watch must never publish")),Poll::Ready(Ok((record,None))) if record.is_empty())
        );
        drop(outbound);
        assert!(receipt.await.is_err());
        for _ in 0..32 {
            events.emit(hint()).unwrap();
        }
        assert!(events.emit(hint()).is_err());
        assert!(events.overloaded.is_cancelled());
    }
}
