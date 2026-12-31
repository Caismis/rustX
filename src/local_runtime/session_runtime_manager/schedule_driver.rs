use super::{RuntimeManagerError, SessionRuntimeManager, error};
use crate::runtime::identity::SessionId;
use crate::scheduler::{
    AdmissionReceipt, DeliveryState, DispatchFailure, ScheduleAdmission, ScheduleBinding,
    ScheduleClaim, ScheduleDriverDiagnostics, ScheduleOperation, ScheduleOperationResult,
    ScheduleTarget,
};
use futures_util::{StreamExt, TryStreamExt, stream};
use tokio::sync::watch;

pub(super) const READ_MS: u64 = 1000;
const RECONCILE_MS: u64 = 30_000;
const DISPATCH_MS: u64 = 2000;
const PAGE: u32 = 64;

impl From<RuntimeManagerError> for DispatchFailure {
    fn from(error: RuntimeManagerError) -> Self {
        Self::Retry(error.to_string().chars().take(1024).collect())
    }
}

struct DriverPermit(watch::Sender<usize>);
impl Drop for DriverPermit {
    fn drop(&mut self) {
        self.0.send_replace(0);
    }
}

impl SessionRuntimeManager {
    /// Read process-local diagnostics without opening a target or composing an Agent.
    /// # Panics
    /// Panics if the diagnostics mutex is poisoned.
    #[must_use]
    pub fn schedule_driver_diagnostics(&self) -> ScheduleDriverDiagnostics {
        self.schedule_diagnostics
            .lock()
            .expect("Scheduler diagnostics")
            .clone()
    }

    pub(super) async fn schedule_target_deleted(&self, session: &SessionId) {
        let id = session.clone();
        let now = self.schedule_clock.now();
        match self
            .product_schedule(move |store| store.target_deleted(&id, now))
            .await
        {
            Ok(true) => {
                self.schedule_catalog_changed.send_modify(|()| {});
                self.schedule_changed.notify_one();
            }
            Ok(false) => {}
            Err(failure) => {
                tracing::warn!(%session, %failure, "Scheduler will reconcile target retirement");
                self.schedule_changed.notify_one();
            }
        }
    }

    async fn reconcile_schedule_targets(&self) -> Result<(), RuntimeManagerError> {
        let mut after = String::new();
        while !self.schedule_stop.is_cancelled() {
            let mut targets = self
                .product_schedule(move |store| store.fixed_targets(&after, PAGE))
                .await?;
            let next = targets
                .get(PAGE as usize - 1)
                .map(|id| id.as_str().to_owned());
            {
                let catalog = self.sessions.catalog.lock().await;
                targets.retain(|id| catalog.schedule_target_retired(id));
            }
            for id in targets {
                self.schedule_target_deleted(&id).await;
            }
            let Some(cursor) = next else { break };
            after = cursor;
        }
        Ok(())
    }

    async fn resolve_schedule_target(
        &self,
        claim: &ScheduleClaim,
    ) -> Result<ScheduleBinding, DispatchFailure> {
        match claim.target {
            ScheduleTarget::Session { .. } => Ok(claim.context.binding.clone()),
            ScheduleTarget::NewOnce { .. } | ScheduleTarget::New => {
                let settings: crate::local_runtime::session::SessionPersistentState =
                    serde_json::from_value(claim.context.settings.clone()).map_err(error)?;
                let workspace = claim
                    .context
                    .workspace_id
                    .as_deref()
                    .map(uuid::Uuid::parse_str)
                    .transpose()
                    .map_err(error)?;
                if let Some(expected) = workspace
                    && self
                        .registered_workspace(&settings.cwd)
                        .map_err(error)?
                        .is_none_or(|r| r.id != expected)
                    && self
                        .sessions
                        .catalog
                        .lock()
                        .await
                        .scheduled_root_binding(&claim.target_session_id)
                        .map_err(error)?
                        .is_none()
                {
                    return Err(DispatchFailure::Permanent("Scheduled Workspace registration changed. Reset the target before resuming.".into()));
                }
                Ok(self
                    .create_scheduled_session(&claim.target_session_id, settings, workspace)
                    .await?)
            }
        }
    }

    async fn dispatch_schedule(
        &self,
        claim: &ScheduleClaim,
        previous: Option<&AdmissionReceipt>,
    ) -> Result<DeliveryState, DispatchFailure> {
        let binding = match previous {
            Some(receipt) => receipt.binding.clone(),
            None => self.resolve_schedule_target(claim).await?,
        };
        let session = &binding.session_id;
        let node = &binding.node_id;
        let inspect = ScheduleOperation::Inspect {
            claim: Box::new(claim.clone()),
        };
        let ScheduleOperationResult::Delivery(existing) =
            self.schedule_operation(session, node, inspect).await?
        else {
            unreachable!("typed delivery lookup")
        };
        let (receipt, state) = match existing {
            Some((receipt, state)) if previous.is_none_or(|saved| *saved == receipt) => {
                (receipt, state)
            }
            Some(_) => {
                return Err(DispatchFailure::Permanent(
                    "Native admission receipt differs from the Scheduler acknowledgement".into(),
                ));
            }
            None if previous.is_some() => {
                return Err(DispatchFailure::Permanent(
                    "Acknowledged native admission is missing. Execution will not be replayed"
                        .into(),
                ));
            }
            None => {
                let admit = ScheduleOperation::Admit {
                    claim: Box::new(claim.clone()),
                };
                let receipt = match self.schedule_operation(session, node, admit).await? {
                    ScheduleOperationResult::Admission(
                        ScheduleAdmission::Admitted { receipt, .. }
                        | ScheduleAdmission::WorkflowAdmitted { receipt, .. }
                        | ScheduleAdmission::Confirmed { receipt },
                    ) => receipt,
                    ScheduleOperationResult::Admission(ScheduleAdmission::SchedulerCapacity) => {
                        return Err(DispatchFailure::Retry(
                            "Target Session pending capacity exhausted".into(),
                        ));
                    }
                    _ => unreachable!("typed admission"),
                };
                (receipt, DeliveryState::Ready)
            }
        };
        if previous.is_none() {
            let now = self.schedule_clock.now();
            self.product_schedule(move |store| store.acknowledge(&receipt, now))
                .await?;
            self.schedule_catalog_changed.send_modify(|()| {});
        }
        if matches!(state, DeliveryState::Ready | DeliveryState::Claimed) {
            self.activate_scheduled_target(&binding, &claim.trigger)
                .await?;
        }
        Ok(state)
    }

    async fn dispatch_session(
        &self,
        mut rows: Vec<(ScheduleClaim, Option<AdmissionReceipt>)>,
    ) -> Result<(), RuntimeManagerError> {
        rows.sort_by_key(|(claim, _)| claim.trigger.occurrence_utc);
        for (claim, receipt) in rows {
            let deadline = self.clock.now_millis().saturating_add(DISPATCH_MS);
            let result = tokio::select! { biased;
                () = self.schedule_stop.cancelled() => return Ok(()),
                () = self.clock.wait_until_millis(deadline) => Err(DispatchFailure::Retry("Scheduler target operation timed out".into())),
                result = self.dispatch_schedule(&claim, receipt.as_ref()) => result,
            };
            {
                let mut diagnostics = self
                    .schedule_diagnostics
                    .lock()
                    .expect("Scheduler diagnostics");
                diagnostics.stores_visited += 1;
                diagnostics.dispatch_failures += u64::from(result.is_err());
            }
            if let Err(failure) = &result {
                tracing::warn!(occurrence=%claim.trigger.correlation(), ?failure, "Scheduled delivery failed");
            }
            let now = self.schedule_clock.now();
            let changed = self
                .product_schedule(move |store| store.record_dispatch(&claim, result, now))
                .await?;
            if changed {
                self.schedule_catalog_changed.send_modify(|()| {});
            }
        }
        Ok(())
    }

    async fn dispatch_schedule_page(
        &self,
        cursor: &mut String,
    ) -> Result<bool, RuntimeManagerError> {
        let after = cursor.clone();
        let rows = self
            .product_schedule(move |store| store.dispatches(&after, PAGE))
            .await?;
        let more = rows.len() == PAGE as usize;
        if let Some((last, _)) = rows.last() {
            *cursor = last.trigger.correlation();
        }
        let mut targets = std::collections::BTreeMap::new();
        for (claim, receipt) in rows {
            targets
                .entry(claim.target_session_id.clone())
                .or_insert_with(Vec::new)
                .push((claim, receipt));
        }
        stream::iter(targets.into_values())
            .map(Ok)
            .try_for_each_concurrent(PAGE as usize, |rows| self.dispatch_session(rows))
            .await?;
        if !more {
            cursor.clear();
        }
        Ok(more)
    }

    async fn schedule_pass(
        &self,
        cursor: &mut String,
        reconcile_at: &mut u64,
    ) -> Result<u64, RuntimeManagerError> {
        let started = self.clock.now_millis();
        if cursor.is_empty() {
            if started >= *reconcile_at {
                self.reconcile_schedule_targets().await?;
                *reconcile_at = self.clock.now_millis().saturating_add(RECONCILE_MS);
            }
            for _ in 0..PAGE {
                let clock = self.schedule_clock.clone();
                let stop = self.schedule_stop.clone();
                let claim = self
                    .product_schedule(move |store| {
                        store.claim_due(clock.now(), || stop.is_cancelled())
                    })
                    .await?;
                if claim.is_none() {
                    break;
                }
                self.schedule_catalog_changed.send_modify(|()| {});
            }
        }
        let more = self.dispatch_schedule_page(cursor).await?;
        let (next, pending) = self
            .product_schedule(|store| Ok((store.next_due()?, store.has_dispatches()?)))
            .await?;
        let now = self.clock.now_millis();
        {
            let mut diagnostics = self
                .schedule_diagnostics
                .lock()
                .expect("Scheduler diagnostics");
            diagnostics.inventory_error = None;
            diagnostics.last_pass_ms = now.saturating_sub(started);
            if !more {
                diagnostics.passes_completed += 1;
            }
        }
        if more {
            return Ok(now);
        }
        let interval = if pending { DISPATCH_MS } else { RECONCILE_MS };
        let wait = next.map_or(interval, |at| {
            u64::try_from((at - self.schedule_clock.now()).num_milliseconds())
                .unwrap_or(0)
                .min(interval)
        });
        Ok(now.saturating_add(wait).min(*reconcile_at))
    }

    pub(crate) async fn run_schedule_driver(&self) -> Result<(), RuntimeManagerError> {
        let _permit = {
            let state = self.registry.0.lock().expect("registry mutex");
            if !state.schedule_open {
                return Ok(());
            }
            if *state.schedule_drivers.borrow() != 0 {
                return Err(error("Scheduler driver already running"));
            }
            state.schedule_drivers.send_replace(1);
            DriverPermit(state.schedule_drivers.clone())
        };
        let mut cursor = String::new();
        let mut reconcile_at = 0;
        while !self.schedule_stop.is_cancelled() {
            let deadline = match self.schedule_pass(&mut cursor, &mut reconcile_at).await {
                Ok(deadline) => deadline,
                Err(failure) => {
                    self.schedule_diagnostics
                        .lock()
                        .expect("Scheduler diagnostics")
                        .inventory_error = Some(failure.to_string());
                    self.clock.now_millis().saturating_add(READ_MS)
                }
            };
            #[cfg(test)]
            if let Some(observer) = self
                .registry
                .0
                .lock()
                .expect("registry mutex")
                .schedule_waiting
                .clone()
            {
                observer.send_replace(deadline);
            }
            tokio::select! {
                () = self.schedule_stop.cancelled() => return Ok(()),
                () = self.schedule_changed.notified() => {},
                () = self.clock.wait_until_millis(deadline) => {},
            }
        }
        Ok(())
    }
}
