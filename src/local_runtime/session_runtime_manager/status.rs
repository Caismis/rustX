use super::{Entry, RuntimeIncarnationId, RuntimeRegistry, SessionRuntimeManager};
use crate::runtime::driver::EffectiveConfiguration;
use crate::runtime::identity::ConversationId;
use crate::session_view::history_observation::{HistoryAccess, HistoryDemand};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{broadcast, watch};

type Observation = Option<(ThreadRuntimeStatus, Option<EffectiveConfiguration>)>;
type Observe = dyn Fn(&super::SessionId, &ConversationId, bool) -> Observation + Send + Sync;

#[derive(Clone, Default)]
pub(crate) struct FleetObserver(Option<Arc<Observe>>);

impl FleetObserver {
    pub(crate) fn observe(
        &self,
        session: &super::SessionId,
        id: &ConversationId,
        detail: bool,
    ) -> Observation {
        self.0.as_ref()?(session, id, detail)
    }
}

impl SessionRuntimeManager {
    pub(crate) fn fleet_observer(&self) -> FleetObserver {
        let registry = Arc::downgrade(&self.registry);
        FleetObserver(Some(Arc::new(move |session, id, detail| {
            let registry = registry.upgrade()?;
            let observation = registry.capture_status(id, StatusRead::Immediate).ok()?;
            if !detail || observation.status == ThreadRuntimeStatus::NotLoaded {
                return Some((observation.status, None));
            }
            let resident = {
                let state = registry.0.lock().ok()?;
                if state.by_session.get(session) != Some(id) || state.fenced(id) {
                    return None;
                }
                match state.entries.get(id)? {
                    Entry::Loaded(resident)
                        if Some(resident.identity.incarnation) == observation.incarnation =>
                    {
                        resident.clone()
                    }
                    Entry::Loading(_) | Entry::Unloading { .. } => {
                        return Some((observation.status, None));
                    }
                    _ => return None,
                }
            };
            let configuration = resident
                .try_observation_runtime()
                .and_then(|runtime| runtime.try_effective_configuration());
            Some((observation.status, configuration))
        })))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThreadRuntimeStatus {
    NotLoaded,
    Idle,
    Active { approval: bool, user_input: bool },
    SystemError,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ThreadStatusObservation {
    pub thread_id: ConversationId,
    pub status: ThreadRuntimeStatus,
    pub incarnation: Option<RuntimeIncarnationId>,
    pub revision: u64,
}
#[derive(Debug, Clone)]
pub(crate) enum ThreadStatusEvent {
    Changed(ThreadStatusObservation),
    ResyncRequired,
}
#[derive(Clone, Copy)]
pub(crate) enum StatusRead {
    Immediate,
    AfterCommit,
}
#[derive(Debug, PartialEq, Eq)]
enum PublishedStatus {
    Unavailable,
    Current(ThreadRuntimeStatus, Option<RuntimeIncarnationId>),
}

#[derive(Debug)]
struct StatusPublisher {
    revision: u64,
    current: HashMap<ConversationId, PublishedStatus>,
    demand: watch::Sender<()>,
    events: broadcast::Sender<ThreadStatusEvent>,
}
impl Default for StatusPublisher {
    fn default() -> Self {
        Self {
            revision: 0,
            current: HashMap::new(),
            demand: watch::channel(()).0,
            events: broadcast::channel(256).0,
        }
    }
}

fn observation_unavailable(message: &str) -> super::RuntimeManagerError {
    super::RuntimeManagerError::Client(
        crate::session_view::types::ViewError::ObservationUnavailable {
            message: message.into(),
        },
    )
}

const TRANSITIONING: ThreadRuntimeStatus = ThreadRuntimeStatus::Active {
    approval: false,
    user_input: false,
};

impl RuntimeRegistry {
    fn capture_status(
        &self,
        id: &ConversationId,
        read: StatusRead,
    ) -> Result<ThreadStatusObservation, super::RuntimeManagerError> {
        #[cfg(feature = "issue-387-profile")]
        crate::session_cost::CAPTURES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        for _ in 0..2 {
            let resident = {
                let mut registry = self.0.lock().expect("registry mutex");
                match registry.entries.observe(id) {
                    StatusSource::Published(status) => return Ok(status),
                    StatusSource::Resident(resident) => resident.clone(),
                }
            };
            let captured = self
                .capture_resident(&resident, read)
                .inspect_err(|_| resident.status_wake.notify_one())?;
            if let Some(status) = captured {
                return Ok(status);
            }
        }
        Err(observation_unavailable(
            "Thread changed during status capture; reread current state",
        ))
    }

    fn capture_resident(
        &self,
        resident: &Arc<super::ResidentRuntime>,
        read: StatusRead,
    ) -> Result<Option<ThreadStatusObservation>, super::RuntimeManagerError> {
        let guard = match read {
            StatusRead::Immediate => resident.status_read.try_lock().ok(),
            StatusRead::AfterCommit => Some(resident.status_read.blocking_lock()),
        };
        let activity = guard.as_ref().and_then(|_| match read {
            StatusRead::Immediate => resident.try_observation_runtime()?.activity(),
            StatusRead::AfterCommit => {
                let runtime = resident.shutdown_runtime()?;
                runtime.activity().or_else(|| {
                    runtime.wait_activity_ready();
                    runtime.activity()
                })
            }
        });
        let id = resident.identity.conversation_id();
        #[cfg(test)]
        {
            let probe = self
                .0
                .lock()
                .expect("registry mutex")
                .probes
                .get(id)
                .cloned();
            if let Some(probe) = probe {
                probe.status_before_publish.enter();
            }
        }
        let mut registry = self.0.lock().expect("registry mutex");
        if !registry.entries.is_current(resident) {
            return Ok(None);
        }
        let publisher = &mut registry.entries.status;
        let Some(activity) = activity else {
            if publisher
                .current
                .insert(id.clone(), PublishedStatus::Unavailable)
                != Some(PublishedStatus::Unavailable)
            {
                let _ = publisher.events.send(ThreadStatusEvent::ResyncRequired);
            }
            return Err(observation_unavailable(
                "Native activity observation unavailable",
            ));
        };
        let status = if activity.system_error {
            ThreadRuntimeStatus::SystemError
        } else if activity.active {
            ThreadRuntimeStatus::Active {
                approval: activity.waiting_on_approval,
                user_input: activity.waiting_on_user_input,
            }
        } else {
            ThreadRuntimeStatus::Idle
        };
        Ok(Some(publisher.record(
            id,
            status,
            Some(resident.identity.incarnation),
        )))
    }
}

impl StatusPublisher {
    fn wait_for_listener(&self, id: &ConversationId) -> Option<watch::Receiver<()>> {
        (self.events.receiver_count() == 0
            && self.current.get(id) != Some(&PublishedStatus::Unavailable))
        .then(|| self.demand.subscribe())
    }

    fn record(
        &mut self,
        id: &ConversationId,
        status: ThreadRuntimeStatus,
        incarnation: Option<RuntimeIncarnationId>,
    ) -> ThreadStatusObservation {
        let value = PublishedStatus::Current(status, incarnation);
        let changed = if status == ThreadRuntimeStatus::NotLoaded {
            self.current.remove(id).is_some()
        } else if self.current.get(id) == Some(&value) {
            false
        } else {
            self.current.insert(id.clone(), value);
            true
        };
        if changed {
            self.revision = self
                .revision
                .checked_add(1)
                .expect("status publication sequence exhausted");
        }
        let event = ThreadStatusObservation {
            thread_id: id.clone(),
            status,
            incarnation,
            revision: self.revision,
        };
        if changed {
            let _ = self.events.send(ThreadStatusEvent::Changed(event.clone()));
        }
        event
    }
}
impl SessionRuntimeManager {
    pub(crate) fn status_notifications(&self) -> broadcast::Receiver<ThreadStatusEvent> {
        let registry = self.registry.0.lock().expect("registry mutex");
        let status = &registry.entries.status;
        let receiver = status.events.subscribe();
        if status.events.receiver_count() == 1 {
            status.demand.send_replace(());
        }
        receiver
    }
    pub(super) fn prepare_status_observer(
        &self,
        resident: &Arc<super::ResidentRuntime>,
    ) -> Option<impl Future<Output = ()> + Send + 'static> {
        let runtime = resident.shutdown_runtime()?;
        #[cfg(test)]
        let probe = self.probe(resident.identity.conversation_id());
        let mut changes = runtime.activity_changes();
        let wake = resident.status_wake.clone();
        let resident = Arc::downgrade(resident);
        let registry = Arc::downgrade(&self.registry);
        Some(async move {
            loop {
                let (Some(registry), Some(runtime)) = (registry.upgrade(), resident.upgrade())
                else {
                    break;
                };
                let dormant = {
                    let state = registry.0.lock().expect("registry mutex");
                    if !state.entries.is_current(&runtime) {
                        break;
                    }
                    state
                        .entries
                        .status
                        .wait_for_listener(runtime.identity.conversation_id())
                };
                if let Some(mut demand) = dormant {
                    drop(runtime);
                    drop(registry);
                    let wait = async {
                        tokio::select! {
                            () = wake.notified() => true,
                            open = demand.changed() => open.is_ok(),
                        }
                    };
                    #[cfg(test)]
                    let wait = probe.status_before_wait.park_when_pending(wait);
                    if !wait.await {
                        break;
                    }
                    continue;
                }
                #[cfg(test)]
                probe
                    .status_captures
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                #[cfg(feature = "issue-387-profile")]
                crate::session_cost::CAPTURES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                #[cfg(feature = "issue-387-profile")]
                crate::session_cost::BLOCKING_JOBS
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                match tokio::task::spawn_blocking(move || {
                    registry.capture_resident(&runtime, StatusRead::Immediate)
                })
                .await
                {
                    Err(_) | Ok(Ok(None)) => break,
                    Ok(Err(_)) => {
                        #[cfg(test)]
                        probe.status_before_recovery.park().await;
                        let Some(recovering) = resident.upgrade() else {
                            break;
                        };
                        #[cfg(test)]
                        let recovery_gate = probe.status_recovery_holding_runtime.clone();
                        if tokio::task::spawn_blocking(move || {
                            let _status_read = recovering.status_read.blocking_lock();
                            if let Some(native) = recovering.shutdown_runtime() {
                                native.wait_activity_ready();
                                #[cfg(test)]
                                recovery_gate.enter();
                            }
                        })
                        .await
                        .is_err()
                        {
                            break;
                        }
                        continue;
                    }
                    Ok(Ok(Some(_))) => {}
                }
                let wait = async {
                    tokio::select! {
                        () = wake.notified() => true,
                        open = changes.changed() => open,
                    }
                };
                #[cfg(test)]
                let wait = probe.status_before_wait.park_when_pending(wait);
                if !wait.await {
                    break;
                }
                #[cfg(test)]
                probe
                    .status_wakes
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                #[cfg(feature = "issue-387-profile")]
                crate::session_cost::WAKEUPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            #[cfg(test)]
            probe.status_exits.send_modify(|exits| *exits += 1);
        })
    }

    pub(crate) async fn history_access(&self, id: ConversationId) -> HistoryAccess {
        let manager = self.clone();
        tokio::task::spawn_blocking(move || {
            match manager
                .registry
                .capture_status(&id, StatusRead::AfterCommit)
                .map(|s| s.status)
            {
                Ok(ThreadRuntimeStatus::NotLoaded) => HistoryAccess::InspectStore,
                Ok(ThreadRuntimeStatus::Idle) => {
                    match manager.published_history(&id, HistoryDemand::Cut) {
                        Ok(Some(history)) => history.access,
                        _ => HistoryAccess::Attach,
                    }
                }
                _ => HistoryAccess::Attach,
            }
        })
        .await
        .unwrap_or(HistoryAccess::Attach)
    }

    pub(crate) async fn thread_status(
        &self,
        id: ConversationId,
        read: StatusRead,
    ) -> Result<ThreadStatusObservation, super::RuntimeManagerError> {
        let registry = self.registry.clone();
        tokio::task::spawn_blocking(move || registry.capture_status(&id, read))
            .await
            .map_err(super::error)?
    }
    async fn capture_thread_statuses(
        &self,
        ids: Vec<ConversationId>,
    ) -> Result<
        Vec<Result<ThreadStatusObservation, super::RuntimeManagerError>>,
        super::RuntimeManagerError,
    > {
        if ids.len() > 64 {
            return Err(super::error("Thread status read limit must be at most 64"));
        }
        let registry = self.registry.clone();
        tokio::task::spawn_blocking(move || {
            ids.into_iter()
                .map(|id| registry.capture_status(&id, StatusRead::Immediate))
                .collect()
        })
        .await
        .map_err(super::error)
    }
    pub(crate) async fn thread_statuses(
        &self,
        ids: Vec<ConversationId>,
    ) -> Result<Vec<ThreadStatusObservation>, super::RuntimeManagerError> {
        self.capture_thread_statuses(ids)
            .await?
            .into_iter()
            .collect()
    }
    pub(crate) async fn thread_status_proofs(
        &self,
        ids: Vec<ConversationId>,
    ) -> Result<Vec<Option<ThreadStatusObservation>>, super::RuntimeManagerError> {
        Ok(self
            .capture_thread_statuses(ids)
            .await?
            .into_iter()
            .map(Result::ok)
            .collect())
    }
    pub(crate) async fn loaded_thread_statuses(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<ThreadStatusObservation>, Option<usize>), super::RuntimeManagerError> {
        if limit == 0 || limit > 64 {
            return Err(super::error("Thread page limit must be 1..64"));
        }
        let (ids, next) = {
            let registry = self.registry.0.lock().expect("registry mutex");
            let mut ids: Vec<_> = registry
                .entries
                .iter()
                .filter(|(_, entry)| !matches!(entry, Entry::StorageOnly(_)))
                .map(|(id, _)| id.clone())
                .collect();
            ids.sort();
            let next = offset.saturating_add(limit);
            (
                ids.iter().skip(offset).take(limit).cloned().collect(),
                (next < ids.len()).then_some(next),
            )
        };
        Ok((self.thread_statuses(ids).await?, next))
    }
}

enum StatusSource<'a> {
    Resident(&'a Arc<super::ResidentRuntime>),
    Published(ThreadStatusObservation),
}

#[derive(Debug, Default)]
pub(super) struct ResidencyEntries {
    entries: HashMap<ConversationId, Entry>,
    status: StatusPublisher,
}

impl std::ops::Deref for ResidencyEntries {
    type Target = HashMap<ConversationId, Entry>;
    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

impl ResidencyEntries {
    pub(super) fn insert(&mut self, id: &ConversationId, entry: Entry) -> Option<Entry> {
        let old = self.entries.insert(id.clone(), entry);
        self.changed(id, old.as_ref());
        old
    }

    pub(super) fn remove(&mut self, id: &ConversationId) -> Option<Entry> {
        let old = self.entries.remove(id);
        self.changed(id, old.as_ref());
        old
    }

    fn changed(&mut self, id: &ConversationId, old: Option<&Entry>) {
        if let Some(Entry::Loaded(previous)) = old {
            previous.status_wake.notify_one();
        }
        self.observe(id);
    }

    fn is_current(&self, resident: &Arc<super::ResidentRuntime>) -> bool {
        matches!(self.get(resident.identity.conversation_id()), Some(Entry::Loaded(current)) if Arc::ptr_eq(current, resident))
    }

    pub(super) fn retirement_failed(&mut self, id: &ConversationId) {
        self.observe(id);
    }

    fn observe(&mut self, id: &ConversationId) -> StatusSource<'_> {
        let (status, incarnation) = match self.entries.get(id) {
            Some(Entry::Loaded(resident)) => return StatusSource::Resident(resident),
            Some(Entry::Loading(_)) => (TRANSITIONING, None),
            Some(Entry::Unloading {
                _runtime: runtime,
                flight,
            }) => {
                let failed = matches!(
                    *flight.result.borrow(),
                    Some(super::Outcome::RetirementUnproven(_))
                );
                (
                    if failed {
                        ThreadRuntimeStatus::SystemError
                    } else {
                        TRANSITIONING
                    },
                    Some(runtime.identity.incarnation),
                )
            }
            None | Some(Entry::StorageOnly(_)) => (ThreadRuntimeStatus::NotLoaded, None),
        };
        StatusSource::Published(self.status.record(id, status, incarnation))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn thread_status_publication_deduplicates_and_bounds_slow_consumer_delivery() {
        let mut publisher = StatusPublisher::default();
        let mut slow = publisher.events.subscribe();
        let id = ConversationId::generate();
        publisher.record(&id, ThreadRuntimeStatus::Idle, None);
        for _ in 0..1_000 {
            publisher.record(&id, ThreadRuntimeStatus::Idle, None);
        }
        assert!(matches!(
            slow.try_recv().unwrap(),
            ThreadStatusEvent::Changed(ThreadStatusObservation {
                status: ThreadRuntimeStatus::Idle,
                ..
            })
        ));
        assert!(matches!(
            slow.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        for i in 0..300 {
            publisher.record(
                &id,
                if i % 2 == 0 {
                    ThreadRuntimeStatus::Active {
                        approval: false,
                        user_input: false,
                    }
                } else {
                    ThreadRuntimeStatus::Idle
                },
                None,
            );
        }
        assert!(matches!(
            slow.try_recv(),
            Err(broadcast::error::TryRecvError::Lagged(_))
        ));
        assert_eq!(publisher.current.len(), 1);
        publisher.record(&id, ThreadRuntimeStatus::NotLoaded, None);
        assert!(
            publisher.current.is_empty(),
            "retirement keeps no tombstone per historical Thread"
        );
    }
}
