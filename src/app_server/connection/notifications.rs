use std::sync::Arc;

use super::{AppServerConnection, Route, release_route};
use crate::app_server::protocol::{JsonRpcVersion, Method, Notification, NotificationMethod};
use crate::local_runtime::configuration::application::ApplicationRead;
use crate::session_view::host::ViewDelivery;

pub(crate) struct NotificationCandidate {
    pub(crate) notification: Notification,
    pub(crate) publication: Option<crate::app_server::registration::Publication>,
    pub(crate) pre_encoded: Option<Arc<str>>,
}

#[allow(clippy::large_enum_variant)]
enum RoutedDelivery {
    Projection(ViewDelivery),
    Auxiliary(rustx_transcript::runtime::auxiliary::observer::AuxiliarySegment),
}

#[derive(Default)]
pub(super) struct ConfigurationInterest {
    versions: std::collections::BTreeMap<String, u64>,
    read_version: u64,
    reading: Option<
        tokio::task::JoinHandle<
            Option<crate::local_runtime::configuration::application::ConfigurationApplication>,
        >,
    >,
}

pub(super) struct RepairInterest {
    delivered: std::collections::BTreeMap<
        crate::local_runtime::configuration::repair::SourceKey,
        RepairCursor,
    >,
    workspaces: std::collections::VecDeque<std::path::PathBuf>,
}

#[derive(Clone, Copy)]
enum RepairCursor {
    Admitted,
    Delivered { sequence: u64, receipt: bool },
}

const REPAIR_INTEREST_WORKSPACES: usize = 64;

impl Default for RepairInterest {
    fn default() -> Self {
        Self {
            delivered: [(
                crate::local_runtime::configuration::repair::SourceKey::User,
                RepairCursor::Admitted,
            )]
            .into(),
            workspaces: std::collections::VecDeque::new(),
        }
    }
}

impl RepairInterest {
    fn observe(&mut self, directory: std::path::PathBuf) -> bool {
        use crate::local_runtime::configuration::repair::SourceKey;
        let admitted =
            if let Some(position) = self.workspaces.iter().position(|known| *known == directory) {
                self.workspaces.remove(position);
                false
            } else {
                self.delivered.insert(
                    SourceKey::Workspace(directory.clone()),
                    RepairCursor::Admitted,
                );
                true
            };
        self.workspaces.push_back(directory);
        if self.workspaces.len() > REPAIR_INTEREST_WORKSPACES
            && let Some(forgotten) = self.workspaces.pop_front()
        {
            self.delivered.remove(&SourceKey::Workspace(forgotten));
        }
        admitted
    }
}

impl AppServerConnection {
    /// Admit the Workspace source a request addresses into this connection's
    /// repair observations, before the request runs: a Session open that
    /// fails on an unrepairable source still announces why.
    ///
    /// Admission is the linearization point: under the interest lock the
    /// source enters owing its current level, and the connection's
    /// notification wakeup is signalled after the lock is released. A parked
    /// reader therefore rechecks and delivers that level with no ledger
    /// change; a reader between its check and its wait keeps the stored
    /// permit. Re-addressing an admitted source changes nothing it delivers.
    pub(super) async fn observe_repair_source(&self, method: &Method) {
        let directory = match method {
            Method::McpCatalog {
                target,
                execution_session: None,
                ..
            }
            | Method::SkillsList {
                target,
                execution_session: None,
                ..
            }
            | Method::SkillsRead {
                target,
                execution_session: None,
                ..
            }
            | Method::SourcesRead { target }
            | Method::SourcesWrite { target, .. }
            | Method::ConfigurationReconcile { target }
            | Method::PythonWorkbench {
                target,
                execution_session: None,
                ..
            }
            | Method::McpProbe {
                target,
                execution_session: None,
                ..
            } => target.workspace().map(std::path::Path::to_path_buf),
            Method::SessionCreate { settings, .. } => Some(settings.cwd.clone()),
            Method::SessionAttach { thread_id } => {
                if let Ok(thread) = self.sessions.thread(thread_id).await {
                    self.sessions
                        .read_settings(&thread.session_id)
                        .await
                        .ok()
                        .map(|(_, settings)| settings.cwd)
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(directory) = directory {
            self.observe_repair_workspace(&directory);
        }
    }

    pub(super) fn observe_repair_workspace(&self, directory: &std::path::Path) {
        let manager = self.host.manager();
        let directory = manager
            .require_registered_workspace(directory)
            .ok()
            .map(|row| row.path);
        if let Some(directory) = directory {
            let admitted = self
                .source_repairs
                .lock()
                .expect("source repair interest")
                .observe(directory);
            if admitted {
                self.changed.notify_one();
            }
        }
    }

    pub(crate) fn next_source_repair(&self) -> Option<NotificationMethod> {
        use crate::local_runtime::configuration::repair::{SourceChange, SourceKey};
        use crate::local_runtime::configuration::settings::SourceTarget;
        if self.initialized.lock().expect("initialize mutex").is_none() {
            return None;
        }
        let ledger = self.host.manager().source_repairs();
        let mut interest = self.source_repairs.lock().expect("source repair interest");
        for (key, cursor) in &mut interest.delivered {
            let (sequence, receipt) = match *cursor {
                RepairCursor::Admitted => ledger.level(key),
                RepairCursor::Delivered {
                    sequence: delivered,
                    receipt: held,
                } => match ledger.changed_after(key, delivered) {
                    Some(SourceChange::Entry(sequence, receipt)) => (sequence, receipt),
                    Some(SourceChange::Absent(sequence)) if held && sequence > delivered => {
                        (sequence, None)
                    }
                    _ => continue,
                },
            };
            *cursor = RepairCursor::Delivered {
                sequence,
                receipt: receipt.is_some(),
            };
            let target = match key {
                SourceKey::User => SourceTarget::User,
                SourceKey::Workspace(directory) => SourceTarget::Workspace {
                    directory: directory.clone(),
                },
            };
            return Some(NotificationMethod::SourceRepairChanged {
                target,
                receipt,
                sequence,
            });
        }
        None
    }

    #[cfg(test)]
    pub(crate) fn observes_repairs_of(
        &self,
        target: &crate::local_runtime::configuration::settings::SourceTarget,
    ) -> bool {
        self.source_repairs
            .lock()
            .expect("source repair interest")
            .delivered
            .contains_key(&target.into())
    }

    async fn next_configuration_change(&self) -> Option<NotificationMethod> {
        let mut interest = self.configuration_interest.lock().await;
        let application = loop {
            if interest.reading.is_none() {
                let manager = self.host.manager().clone();
                match manager.try_next_configuration_application(&interest.versions) {
                    ApplicationRead::Ready(Some(application)) => break application,
                    ApplicationRead::Ready(None) => return None,
                    ApplicationRead::Busy => {}
                }
                let versions = interest.versions.clone();
                interest.read_version = *manager.configuration_changes().borrow();
                interest.reading = Some(tokio::task::spawn_blocking(move || {
                    manager.next_configuration_application(&versions)
                }));
            }
            let result = interest.reading.as_mut().expect("application read").await;
            interest.reading = None;
            if let Some(application) = result.ok()? {
                break application;
            }
            if interest.read_version == *self.host.manager().configuration_changes().borrow() {
                return None;
            }
        };
        let projection =
            crate::local_runtime::configuration::observation::session_application(&application)
                .ok()?;
        interest
            .versions
            .insert(application.scope, application.version);
        Some(NotificationMethod::ConfigurationChanged {
            application: projection,
        })
    }

    fn next_ownership_invalidation(&self) -> Option<NotificationMethod> {
        let mut delivered = self
            .ownership_invalidations_delivered
            .lock()
            .expect("ownership invalidation cursor");
        let (sequence, session_id, retired_through) = self
            .summary_invalidations
            .next_ownership_after(*delivered)?;
        *delivered = sequence;
        Some(NotificationMethod::OwnershipRetired {
            session_id,
            retired_through: retired_through.to_string(),
        })
    }

    fn next_summary_invalidation(&self) -> Option<NotificationMethod> {
        let mut delivered = self
            .summary_invalidations_delivered
            .lock()
            .expect("summary invalidation cursor");
        let (sequence, session_id, catalog_changed) =
            self.summary_invalidations.next_after(*delivered)?;
        *delivered = sequence;
        Some(NotificationMethod::SummaryInvalidated {
            session_id,
            catalog_changed,
        })
    }

    async fn next_level_notification(&self) -> Option<NotificationMethod> {
        if let Some(notification) = self
            .next_ownership_invalidation()
            .or_else(|| self.next_summary_invalidation())
        {
            return Some(notification);
        }
        self.next_configuration_change()
            .await
            .or_else(|| self.next_source_repair())
            .or_else(|| self.next_schedule_change())
    }

    fn next_schedule_change(&self) -> Option<NotificationMethod> {
        if self.initialized.lock().expect("initialize mutex").is_none() {
            return None;
        }
        let mut changes = self.schedule_changes.lock().expect("task catalog changes");
        if !changes.has_changed().unwrap_or(false) {
            return None;
        }
        changes.borrow_and_update();
        Some(NotificationMethod::ScheduleChanged {})
    }

    /// Wait for one routed notification. No per-Session event queues or pump tasks.
    /// # Panics
    /// Panics if a connection routing mutex is poisoned.
    pub async fn next_notification(&self) -> Notification {
        loop {
            let NotificationCandidate {
                notification,
                publication,
                pre_encoded: _,
            } = tokio::select! {
                event = self.service_events.next() => {
                    if event.fence.as_ref().is_some_and(tokio_util::sync::CancellationToken::is_cancelled) { continue; }
                    let _ = event.emitted.send(());
                    return event.notification;
                },
                candidate = self.next_notification_candidate() => candidate,
            };
            if let Some(publication) = publication {
                let record = crate::app_server::transport::serialize_record(&notification)
                    .expect("bounded native notification");
                if matches!(
                    publication.hand_off(&record, |_| std::task::Poll::Ready(Ok(()))),
                    crate::app_server::registration::Acceptance::Discarded
                ) {
                    continue;
                }
            }
            return notification;
        }
    }

    async fn next_thread_status(&self) -> NotificationMethod {
        if self.initialized.lock().expect("initialize mutex").is_none() {
            return std::future::pending().await;
        }
        let mut events = self.thread_status_events.lock().await;
        match events.recv().await {
            Ok(crate::local_runtime::session_runtime_manager::status::ThreadStatusEvent::Changed(event)) => NotificationMethod::ThreadStatusChanged(event.into()),
            Ok(crate::local_runtime::session_runtime_manager::status::ThreadStatusEvent::ResyncRequired) => NotificationMethod::ThreadStatusResyncRequired {},
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                *events = events.resubscribe();
                NotificationMethod::ThreadStatusResyncRequired {}
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => std::future::pending().await,
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) async fn next_notification_candidate(&self) -> NotificationCandidate {
        let _reader = self.reader.lock().await;
        let mut configuration_changes = self.host.manager().configuration_changes();
        let mut summary_invalidations = self.summary_invalidations.changes();
        let mut source_repairs = self.host.manager().source_repairs().subscribe();
        let mut schedule_changes = self
            .schedule_changes
            .lock()
            .expect("task catalog changes")
            .clone();
        let level_notification = |notification| NotificationCandidate {
            notification: Notification {
                jsonrpc: JsonRpcVersion::V2,
                notification,
            },
            publication: None,
            pre_encoded: None,
        };
        loop {
            let levels = self.next_level_notification();
            tokio::pin!(levels);
            let levels_pending = match futures_util::poll!(&mut levels) {
                std::task::Poll::Ready(Some(notification)) => {
                    return level_notification(notification);
                }
                std::task::Poll::Ready(None) => false,
                std::task::Poll::Pending => true,
            };
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let mut routes: Vec<_> = self
                .routes
                .lock()
                .expect("routes mutex")
                .active
                .values()
                .cloned()
                .collect();
            #[cfg(feature = "issue-387-profile")]
            crate::session_cost::ROUTES
                .fetch_add(routes.len(), std::sync::atomic::Ordering::Relaxed);
            if routes.is_empty() {
                tokio::select! {
                    status=self.next_thread_status()=>return level_notification(status),
                    notification = &mut levels, if levels_pending => {
                        if let Some(notification) = notification {
                            return level_notification(notification);
                        }
                    },
                    () = &mut changed => {},
                    _ = configuration_changes.changed() => {},
                    _ = summary_invalidations.changed() => {},
                    _ = source_repairs.changed() => {},
                    _ = schedule_changes.changed() => {},
                }
                continue;
            }
            let start = self
                .next_route
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                % routes.len();
            routes.rotate_left(start);
            let pending: Vec<_> = routes
                .into_iter()
                .map(|route| {
                    Box::pin(async move {
                        let (registration, subscription, next_frame) =
                            route.registration.wait_following().await;
                        let delivery = if route.client.subscription_live() {
                            tokio::select! {
                                event = subscription.next_display(next_frame) => RoutedDelivery::Projection(event),
                                segment = subscription.next_auxiliary() => RoutedDelivery::Auxiliary(segment),
                            }
                        } else {
                            RoutedDelivery::Projection(ViewDelivery::Closed)
                        };
                        (route, delivery, Some(subscription), registration)
                    })
                })
                .collect();
            let (route, delivery, observed, registration) = tokio::select! {
                status=self.next_thread_status()=>return level_notification(status),
                notification = &mut levels, if levels_pending => {
                    if let Some(notification) = notification {
                        return level_notification(notification);
                    }
                    continue;
                },
                () = &mut changed => continue,
                _ = configuration_changes.changed() => continue,
                _ = summary_invalidations.changed() => continue,
                _ = source_repairs.changed() => continue,
                _ = schedule_changes.changed() => continue,
                result = futures_util::future::select_all(pending) => result.0,
            };
            if let Some(candidate) =
                self.routed_notification(&route, delivery, observed, registration)
            {
                return candidate;
            }
        }
    }
    #[allow(clippy::too_many_lines)]
    fn routed_notification(
        &self,
        route: &Arc<Route>,
        delivery: RoutedDelivery,
        observed: Option<crate::session_view::host::ViewSubscription>,
        registration: crate::app_server::registration::Registration,
    ) -> Option<NotificationCandidate> {
        let target = route.target.clone();
        let mut publication = None;
        let mut pre_encoded = None;
        let notification = match delivery {
            RoutedDelivery::Auxiliary(segment) => {
                let access = self
                    .delivery_access
                    .clone()
                    .filter(|access| !access.is_cancelled())?;
                let registration_id = registration.id.clone();
                publication = Some(registration.auxiliary(
                    access,
                    route.clone(),
                    self.host.revocations().clone(),
                ));
                NotificationMethod::Auxiliary {
                    target,
                    registration_id,
                    segment,
                }
            }
            RoutedDelivery::Projection(ViewDelivery::View { view, encoded_view }) => {
                let registration_id = registration.id.clone();
                publication = Some(registration.view(
                    #[cfg(test)]
                    &view,
                ));
                pre_encoded = Some(encoded_view);
                NotificationMethod::View {
                    registration_id,
                    target,
                    view,
                }
            }
            RoutedDelivery::Projection(ViewDelivery::Delta {
                delta,
                encoded_delta,
                #[cfg(test)]
                view,
                #[cfg(not(test))]
                view: _,
            }) => {
                let registration_id = registration.id.clone();
                publication = Some(registration.view(
                    #[cfg(test)]
                    &view,
                ));
                pre_encoded = Some(encoded_delta);
                NotificationMethod::ViewDelta {
                    registration_id,
                    target,
                    delta,
                }
            }
            RoutedDelivery::Projection(ViewDelivery::Unavailable { message }) => {
                let registration_id = registration.id.clone();
                publication = Some(registration.recovery());
                NotificationMethod::ObservationUnavailable {
                    registration_id,
                    target,
                    message: message.chars().take(512).collect(),
                }
            }
            RoutedDelivery::Projection(ViewDelivery::Closed)
                if observed
                    .is_some_and(|subscription| route.attachment.superseded(&subscription)) =>
            {
                return None;
            }
            RoutedDelivery::Projection(ViewDelivery::Closed | ViewDelivery::Exhausted) => {
                release_route(&self.host, &self.routes, route);
                NotificationMethod::Closed { target }
            }
            RoutedDelivery::Projection(ViewDelivery::Pending) => {
                unreachable!("async delivery never returns Pending")
            }
        };
        Some(NotificationCandidate {
            notification: Notification {
                jsonrpc: JsonRpcVersion::V2,
                notification,
            },
            publication,
            pre_encoded,
        })
    }
}
