use super::super::fleet::{
    self, BoardPost, Closing, FleetAction, FleetCommand, FleetMember, FleetOutcome,
    InterruptStatus, Interruption,
};
use super::{Entry, SessionRuntimeManager};
use crate::runtime::{conversation_runtime::CancelAttemptError, local_storage::ProductRoot};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::sync::{Mutex as Gate, Notify};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(super) struct Delivery {
    pub(super) changed: Arc<Notify>,
    pub(super) driver:
        std::sync::OnceLock<Box<dyn Fn() -> Option<Arc<SessionRuntimeManager>> + Send + Sync>>,
    gates: Mutex<HashMap<String, Weak<Gate<()>>>>,
}

impl Delivery {
    pub(super) fn gate(&self, id: &str) -> Arc<Gate<()>> {
        let mut gates = self.gates.lock().expect("Fleet gates");
        if let Some(gate) = gates.get(id).and_then(Weak::upgrade) {
            return gate;
        }
        gates.retain(|_, gate| gate.strong_count() > 0);
        let gate = Arc::new(Gate::new(()));
        gates.insert(id.into(), Arc::downgrade(&gate));
        gate
    }
}

#[derive(Default)]
struct Lane {
    through: i64,
    writer: Option<tokio::task::JoinHandle<Result<i64, String>>>,
}

type Lanes = HashMap<(String, String, String), Lane>;

impl SessionRuntimeManager {
    pub(super) async fn apply_fleet_command(
        &self,
        command: FleetCommand,
    ) -> Result<FleetOutcome, String> {
        let (id, revision, departing) = match &command.action {
            FleetAction::Stop {
                fleet_id,
                expected_revision,
                ..
            }
            | FleetAction::Disband {
                fleet_id,
                expected_revision,
            } => (fleet_id, expected_revision, None),
            FleetAction::Remove {
                fleet_id,
                expected_revision,
                membership_id,
            } => (fleet_id, expected_revision, Some(membership_id)),
            _ => return self.ordinary_fleet_command(command).await,
        };
        let root = self.sessions.catalog.lock().await.product.clone();
        if let Some(intent) = fleet::closing(&root)?
            .into_iter()
            .find(|c| c.command == command)
        {
            return self.fleet_manager().finish_close(&root, intent).await;
        }
        let Some(mut team) = fleet::list(&root)?
            .into_iter()
            .find(|f| &f.fleet_id == id && &f.revision == revision && f.run_id.is_some())
        else {
            return self.ordinary_fleet_command(command).await;
        };
        if let Some(member) = departing {
            team.members.retain(|m| &m.membership_id == member);
            if team.members.is_empty() {
                return self.ordinary_fleet_command(command).await;
            }
        }
        let intent = Closing {
            agent_payload: None,
            command,
            members: team.members,
            interruptions: vec![],
        };
        if !fleet::begin_close(&root, &intent, &team.revision)? {
            return self.ordinary_fleet_command(intent.command).await;
        }
        self.fleet_delivery.changed.notify_one();
        self.fleet_manager().finish_close(&root, intent).await
    }
}

impl super::FleetManager {
    fn capture(registry: &super::RuntimeRegistry, m: &FleetMember) -> Interruption {
        let mut report = Interruption {
            membership_id: m.membership_id.clone(),
            attempt_id: None,
            status: InterruptStatus::Unknown,
        };
        let resident = {
            let registry = registry.0.lock().expect("registry mutex");
            match registry.entries.get(&m.conversation_id) {
                Some(Entry::Loaded(resident)) => resident.clone(),
                None => {
                    report.status = InterruptStatus::Idle;
                    return report;
                }
                _ => return report,
            }
        };
        if let Some(native) = resident.shutdown_runtime() {
            report.attempt_id = native.fleet_attempt();
            if report.attempt_id.is_none() {
                report.status = InterruptStatus::Idle;
            }
        }
        report
    }

    fn interrupt(registry: &super::RuntimeRegistry, m: &FleetMember, report: &mut Interruption) {
        let Some(attempt) = &report.attempt_id else {
            return;
        };
        let resident = {
            let registry = registry.0.lock().expect("registry mutex");
            let Some(Entry::Loaded(resident)) = registry.entries.get(&m.conversation_id) else {
                return;
            };
            resident.clone()
        };
        let Ok(_lease) = resident.identity.client().admit_operation() else {
            return;
        };
        let Some(native) = resident.shutdown_runtime() else {
            return;
        };
        report.status = match native.cancel_current_attempt(attempt) {
            Ok(_) => InterruptStatus::Pending,
            Err(CancelAttemptError::NoCurrentAttempt) => InterruptStatus::Finished,
            Err(CancelAttemptError::PauseFailed { .. }) => InterruptStatus::Failed,
        };
    }

    pub(super) async fn finish_close(
        &self,
        root: &ProductRoot,
        intent: Closing,
    ) -> Result<FleetOutcome, String> {
        let gate = self
            .fleet_delivery
            .gate(&format!("close:{}", intent.command.command_id));
        let _owner = gate.lock().await;
        let Some(mut intent) = fleet::closing(root)?
            .into_iter()
            .find(|c| c.command == intent.command)
        else {
            return fleet::finish_intent(root, intent);
        };
        let registry = (self.registry)().ok_or("Fleet runtime unavailable")?;
        for m in &intent.members {
            let gate = self.fleet_delivery.gate(&m.membership_id);
            let _fence = gate.lock().await;
            self.reconcile_member(root, m).await?;
        }
        if matches!(
            intent.command.action,
            FleetAction::Stop {
                interrupt: true,
                ..
            }
        ) && intent.interruptions.is_empty()
        {
            intent.interruptions = intent
                .members
                .iter()
                .map(|m| Self::capture(&registry, m))
                .collect();
            intent.persist_targets(root)?;
        }
        for (member, report) in intent.members.iter().zip(&mut intent.interruptions) {
            Self::interrupt(&registry, member, report);
        }
        let catalog = self.catalog.lock().await;
        fleet::finish_intent(&catalog.product, intent)
    }

    async fn reconcile_member(
        &self,
        root: &ProductRoot,
        member: &FleetMember,
    ) -> Result<(), String> {
        let mut after = 0;
        let through = fleet::head(root)?;
        loop {
            let page = fleet::pending(root, after, through)?;
            let Some((last, _)) = page.last() else {
                return Ok(());
            };
            after = *last;
            let checks: Vec<_> = page
                .into_iter()
                .filter(|(_, p)| p.recipients.contains(member))
                .map(|(_, p)| (p.key(member), p.text(member)))
                .collect();
            if checks.is_empty() {
                continue;
            }
            self.has_receipts(member, checks).await?;
        }
    }

    async fn has_receipts(
        &self,
        member: &FleetMember,
        checks: Vec<(String, String)>,
    ) -> Result<bool, String> {
        use crate::durable::{InboxStore, SqliteConversationStore};
        let access = self
            .catalog
            .lock()
            .await
            .acquire_read(&member.session_id, None)
            .map_err(|e| e.to_string())?;
        if access.conversation_id != member.conversation_id {
            return Err("Fleet target changed".into());
        }
        tokio::task::spawn_blocking(move || {
            let store = SqliteConversationStore::open_existing(
                access.conversation_id,
                &access.database_path,
            )?
            .with_lifecycle(access.allocation);
            let mut complete = true;
            for (key, text) in checks {
                complete &= store.lookup_fleet(&key, &text)?.is_some();
            }
            Ok::<_, crate::durable::ConversationStoreError>(complete)
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
    }
}

impl SessionRuntimeManager {
    async fn deliver(
        &self,
        root: ProductRoot,
        post: Arc<BoardPost>,
        member: FleetMember,
        seq: i64,
    ) -> Result<i64, String> {
        {
            let gate = self.fleet_delivery.gate(&member.membership_id);
            let _right = gate.lock().await;
            if !fleet::eligible(&root, &post, &member)?
                || self
                    .fleet_manager()
                    .has_receipts(&member, vec![(post.key(&member), post.text(&member))])
                    .await?
                || !fleet::eligible(&root, &post, &member)?
            {
                return Ok(seq);
            }
        }
        let identity = self
            .load(&member.session_id, None)
            .await
            .map_err(|e| e.to_string())?;
        if identity.conversation_id() != &member.conversation_id {
            return Err("Fleet target changed".into());
        }
        let right = self
            .fleet_delivery
            .gate(&member.membership_id)
            .lock_owned()
            .await;
        let lease = identity
            .client()
            .admit_operation()
            .map_err(|e| e.to_string())?;
        #[cfg(test)]
        let probe = self.probe(&member.conversation_id);
        tokio::task::spawn_blocking(move || {
            let _right = right;
            let _lease = lease;
            if !fleet::eligible(&root, &post, &member)? {
                return Ok(seq);
            }
            let native = identity
                .resident
                .upgrade()
                .and_then(|r| r.shutdown_runtime())
                .ok_or("Fleet runtime unavailable")?;
            #[cfg(test)]
            probe.fleet_writer.enter();
            native.accept_fleet(&post.key(&member), &post.text(&member))?;
            Ok(seq)
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn scan_board(
        &self,
        root: &ProductRoot,
        lanes: &mut Lanes,
        stop: &CancellationToken,
    ) -> Result<bool, String> {
        let mut after = 0;
        for ((_, _, membership), lane) in lanes.iter_mut() {
            if lane
                .writer
                .as_ref()
                .is_some_and(tokio::task::JoinHandle::is_finished)
            {
                match lane
                    .writer
                    .take()
                    .expect("finished writer")
                    .await
                    .map_err(|e| e.to_string())?
                {
                    Ok(through) => lane.through = through,
                    Err(error) => eprintln!("Fleet delivery to {membership} pending: {error}"),
                }
            }
        }
        let mut active = std::collections::HashSet::new();
        let through = fleet::head(root)?;
        while !stop.is_cancelled() {
            let page = fleet::pending(root, after, through)?;
            if page.is_empty() {
                break;
            }
            for (seq, post) in page {
                after = seq;
                let post = Arc::new(post);
                let mut terminal = true;
                for member in &post.recipients {
                    let key = (
                        post.run_id.clone(),
                        post.sender.id().to_owned(),
                        member.membership_id.clone(),
                    );
                    active.insert(key.clone());
                    let lane = lanes.entry(key).or_default();
                    if lane.through >= seq {
                        continue;
                    }
                    terminal = false;
                    if lane.writer.is_none() {
                        let manager = self.clone();
                        let root = root.clone();
                        let post = post.clone();
                        let member = member.clone();
                        lane.writer = Some(tokio::spawn(async move {
                            manager.deliver(root, post, member, seq).await
                        }));
                    }
                }
                if terminal {
                    fleet::settle(root, seq)?;
                }
            }
            tokio::task::yield_now().await;
        }
        lanes.retain(|key, lane| {
            active.contains(key) || lane.writer.as_ref().is_some_and(|w| !w.is_finished())
        });
        Ok(after != 0)
    }

    pub(crate) async fn run_fleet_driver(&self, stop: CancellationToken) {
        let root = self.sessions.catalog.lock().await.product.clone();
        let driver = Arc::new(self.clone());
        if let Err(error) = fleet::spawn::recover(&root) {
            eprintln!("Fleet reservation recovery failed: {error}");
        } else {
            let weak = Arc::downgrade(&driver);
            let _ = self
                .fleet_delivery
                .driver
                .set(Box::new(move || weak.upgrade()));
        }
        self.recover_peer_sends().await;
        let mut lanes = Lanes::new();
        let mut closing = HashMap::<String, tokio::task::JoinHandle<()>>::new();
        while !stop.is_cancelled() {
            closing.retain(|_, job| !job.is_finished());
            let mut pending = false;
            match fleet::closing(&root) {
                Ok(intents) => {
                    for intent in intents {
                        pending = true;
                        closing
                            .entry(intent.command.command_id.clone())
                            .or_insert_with(|| {
                                let manager = self.clone();
                                let root = root.clone();
                                tokio::spawn(async move {
                                    if let Err(error) =
                                        manager.fleet_manager().finish_close(&root, intent).await
                                    {
                                        eprintln!("Fleet closure pending: {error}");
                                    }
                                })
                            });
                    }
                }
                Err(error) => {
                    pending = true;
                    eprintln!("Fleet recovery pending: {error}");
                }
            }
            pending |= self
                .scan_board(&root, &mut lanes, &stop)
                .await
                .unwrap_or_else(|error| {
                    eprintln!("Fleet scan failed: {error}");
                    true
                });
            tokio::select! {
                ()=stop.cancelled()=>break,
                ()=self.fleet_delivery.changed.notified()=>{},
                ()=tokio::time::sleep(Duration::from_millis(250)),if pending=>{},
            }
        }
        for writer in lanes.into_values().filter_map(|lane| lane.writer) {
            let _ = writer.await;
        }
        for job in closing.into_values() {
            let _ = job.await;
        }
    }
}
