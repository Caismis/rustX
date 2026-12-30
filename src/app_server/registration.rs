//! Connection-local registration acceptance. This is delivery coordination,
//! never a second cursor or history owner.
//!
//! Acceptance lock order: WebSocket Socket (outer) -> carrier retirement fence
//! -> route table -> registration slot -> native attachment/Projection.
//! Readiness and Flush complete outside the carrier/registration boundary.
//! Replacement acquires neither Socket nor the carrier fence. Teardown releases
//! the carrier fence before closing routes. No await occurs in a slot.
use super::protocol::RequestId;
use crate::runtime_client::host::ViewSubscription;
#[cfg(test)]
use crate::runtime_client::types::RuntimeClientCursor;
use std::{
    io,
    sync::{Arc, Mutex},
    task::Poll,
};

const DISPLAY_FRAME_INTERVAL: std::time::Duration = std::time::Duration::from_millis(33);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    PendingReceipt,
    Following,
    RecoveryRequired,
    Retired,
}
struct Current {
    id: String,
    state: State,
    native: ViewSubscription,
    next_frame: Option<tokio::time::Instant>,
    #[cfg(test)]
    accepted: RuntimeClientCursor,
}
#[derive(Default)]
pub(crate) struct Slot {
    current: Mutex<Option<Current>>,
    changed: tokio::sync::Notify,
    writer: futures_util::task::AtomicWaker,
    delivery: Arc<tokio::sync::Mutex<()>>,
    #[cfg(test)]
    probe: Mutex<Option<tokio::sync::watch::Sender<bool>>>,
}
pub(crate) struct Registration {
    delivery_guard: Option<tokio::sync::OwnedMutexGuard<()>>,
    slot: Arc<Slot>,
    pub(crate) id: String,
}
pub(super) enum Kind {
    Receipt {
        superseded: String,
    },
    View {
        #[cfg(test)]
        cursor: RuntimeClientCursor,
    },
    Unavailable,
    Auxiliary {
        access: tokio_util::sync::CancellationToken,
        route: Arc<super::connection::Route>,
        revocations: Arc<super::delivery_access::Revocations>,
    },
}
pub(crate) struct Publication {
    registration: Registration,
    kind: Kind,
}
pub(crate) enum Acceptance<T> {
    Accepted(Option<String>, T),
    Pending,
    Discarded,
    Failed(io::Error),
}
impl Slot {
    #[cfg(test)]
    pub(crate) fn accepted_cursor(&self) -> Option<RuntimeClientCursor> {
        self.current
            .lock()
            .expect("registration")
            .as_ref()
            .map(|current| current.accepted)
    }
    #[cfg(test)]
    pub(crate) fn install_wait_probe(&self) -> tokio::sync::watch::Receiver<bool> {
        let (send, receive) = tokio::sync::watch::channel(false);
        *self.probe.lock().expect("registration probe") = Some(send);
        receive
    }
    pub(crate) fn replace(
        self: &Arc<Self>,
        install: impl FnOnce() -> Result<ViewSubscription, super::protocol::RpcError>,
        #[cfg(test)] after: RuntimeClientCursor,
    ) -> Result<Registration, super::protocol::RpcError> {
        #[cfg(test)]
        if self.current.try_lock().is_err()
            && let Some(probe) = self.probe.lock().expect("registration test probe").as_ref()
        {
            probe.send_replace(true);
        }
        let mut current = self.current.lock().expect("registration");
        let native = install()?;
        let id = uuid::Uuid::new_v4().to_string();
        *current = Some(Current {
            id: id.clone(),
            state: State::PendingReceipt,
            native,
            next_frame: None,
            #[cfg(test)]
            accepted: after,
        });
        self.changed.notify_waiters();
        self.writer.wake();
        Ok(Registration {
            delivery_guard: None,
            slot: self.clone(),
            id,
        })
    }
    pub(crate) fn following(
        self: &Arc<Self>,
    ) -> Option<(Registration, ViewSubscription, Option<tokio::time::Instant>)> {
        let current = self.current.lock().expect("registration");
        let current = current
            .as_ref()
            .filter(|value| value.state == State::Following)?;
        Some((
            Registration {
                delivery_guard: None,
                slot: self.clone(),
                id: current.id.clone(),
            },
            current.native.clone(),
            current.next_frame,
        ))
    }
    pub(crate) async fn wait_following(
        self: &Arc<Self>,
    ) -> (Registration, ViewSubscription, Option<tokio::time::Instant>) {
        loop {
            let wake = self.changed.notified();
            tokio::pin!(wake);
            wake.as_mut().enable();
            {
                let delivery = self.delivery.clone().lock_owned().await;
                if let Some((mut registration, native, next_frame)) = self.following() {
                    registration.delivery_guard = Some(delivery);
                    return (registration, native, next_frame);
                }
            }
            wake.await;
        }
    }
    pub(crate) fn receipt_for(
        self: &Arc<Self>,
        registration_id: &str,
        id: &RequestId,
    ) -> io::Result<Publication> {
        Registration {
            delivery_guard: None,
            slot: self.clone(),
            id: registration_id.to_owned(),
        }
        .receipt(id)
    }
    pub(crate) fn retire(&self) {
        if let Some(current) = self.current.lock().expect("registration").as_mut() {
            current.state = State::Retired;
        }
        self.changed.notify_waiters();
        self.writer.wake();
    }
}
impl Registration {
    pub(crate) fn receipt(self, id: &RequestId) -> io::Result<Publication> {
        let superseded = super::transport::serialize_record(&super::rpc_error::failure(
            Some(id.clone()),
            super::rpc_error::domain(super::protocol::ErrorData::SubscriptionSuperseded),
        ))?;
        Ok(Publication {
            registration: self,
            kind: Kind::Receipt { superseded },
        })
    }
    pub(crate) fn view(self, #[cfg(test)] cursor: RuntimeClientCursor) -> Publication {
        Publication {
            registration: self,
            kind: Kind::View {
                #[cfg(test)]
                cursor,
            },
        }
    }
    pub(super) fn auxiliary(
        self,
        access: tokio_util::sync::CancellationToken,
        route: Arc<super::connection::Route>,
        revocations: Arc<super::delivery_access::Revocations>,
    ) -> Publication {
        Publication {
            registration: self,
            kind: Kind::Auxiliary {
                access,
                route,
                revocations,
            },
        }
    }
    pub(crate) fn recovery(self) -> Publication {
        let mut slot = self.slot.current.lock().expect("registration");
        if let Some(current) = slot
            .as_mut()
            .filter(|current| current.id == self.id && current.state == State::Following)
        {
            current.state = State::RecoveryRequired;
        }
        drop(slot);
        self.slot.writer.wake();
        Publication {
            registration: self,
            kind: Kind::Unavailable,
        }
    }
}
impl Publication {
    pub(crate) fn oversized(self) -> Self {
        self.registration.recovery()
    }

    pub(crate) fn discarded(&self, cx: &std::task::Context<'_>) -> bool {
        self.registration.slot.writer.register(cx.waker());
        let slot = self.registration.slot.current.lock().expect("registration");
        let current = slot
            .as_ref()
            .filter(|current| current.id == self.registration.id);
        match (&self.kind, current) {
            (Kind::Receipt { .. }, _) => false,
            (Kind::View { .. }, Some(current)) => current.state != State::Following,
            (Kind::Auxiliary { access, .. }, Some(current)) => {
                access.is_cancelled() || current.state != State::Following
            }
            (Kind::Unavailable, Some(current)) => current.state != State::RecoveryRequired,
            _ => true,
        }
    }

    pub(crate) fn hand_off<T>(
        &self,
        record: &str,
        accept: impl FnOnce(&str) -> Poll<io::Result<T>>,
    ) -> Acceptance<T> {
        if let Kind::Auxiliary {
            access,
            route,
            revocations,
        } = &self.kind
        {
            return revocations.publish(|| {
                if access.is_cancelled() || route.attachment.read_authority().is_err() {
                    return Acceptance::Discarded;
                }
                self.hand_off_current(record, accept)
            });
        }
        self.hand_off_current(record, accept)
    }
    fn hand_off_current<T>(
        &self,
        record: &str,
        accept: impl FnOnce(&str) -> Poll<io::Result<T>>,
    ) -> Acceptance<T> {
        let mut slot = self.registration.slot.current.lock().expect("registration");
        let current = slot
            .as_mut()
            .filter(|current| current.id == self.registration.id);
        let replacement = match (&self.kind, current.as_ref()) {
            (Kind::Receipt { .. }, Some(current)) if current.state == State::PendingReceipt => None,
            (Kind::Receipt { superseded }, _) => Some(superseded.as_str()),
            (Kind::View { .. } | Kind::Auxiliary { .. }, Some(current))
                if current.state == State::Following =>
            {
                None
            }
            (Kind::Unavailable, Some(current)) if current.state == State::RecoveryRequired => None,
            _ => return Acceptance::Discarded,
        };
        match accept(replacement.unwrap_or(record)) {
            Poll::Pending => Acceptance::Pending,
            Poll::Ready(Err(error)) => Acceptance::Failed(error),
            Poll::Ready(Ok(value)) => {
                if let Some(current) = current {
                    if matches!(self.kind, Kind::Receipt { .. })
                        && current.state == State::PendingReceipt
                    {
                        current.state = State::Following;
                    }
                    if let Kind::View {
                        #[cfg(test)]
                        cursor,
                    } = self.kind
                    {
                        current.next_frame =
                            Some(tokio::time::Instant::now() + DISPLAY_FRAME_INTERVAL);
                        #[cfg(test)]
                        {
                            current.accepted = cursor;
                        }
                    }
                }
                self.registration.slot.changed.notify_waiters();
                Acceptance::Accepted(replacement.map(str::to_owned), value)
            }
        }
    }
}
