mod content;
mod effects;

use super::{
    InvocationContext,
    bridge::{Controller, Stop},
};
use crate::durable::{ConversationStore, script::ParkDependencies};
use crate::message::{content::FileReference, types::ToolCallOccurrenceRef};
use crate::runtime::identity::AttemptId;
use crate::tools::types::{ToolExecutionResult, ToolInvocationId};
use futures_util::future::BoxFuture;
use rustx_code_mode_protocol::{
    Delivery, Environment, Frontier, Output, Reply, Request, RequestId, StoreChanges, fingerprint,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

#[derive(Serialize, Deserialize, PartialEq)]
enum Record {
    Start {
        attempt: AttemptId,
        turn: u32,
        code: String,
        store: BTreeMap<String, Value>,
        capabilities: Value,
        environment: Environment,
        fingerprint: String,
        deadline: Option<u64>,
    },
    Issued(RequestId, Request),
    Output(Output),
    Frontier(Frontier, bool),
    Delivered {
        id: RequestId,
        sequence: u32,
        time_ms: u64,
    },
    Park(Vec<RequestId>),
    Dispatched(RequestId, String),
    Completed {
        receipt: Option<Value>,
        artifacts: Vec<FileReference>,
        id: RequestId,
        status: crate::tools::types::ToolExecutionStatus,
        todos: Vec<crate::tools::todo::TodoEffect>,
        deliveries: Vec<crate::tools::session_files::SessionFileReference>,
    },
    Chunk(String),
    Ready(RequestId, content::Receipt),
    Candidate(Box<ToolExecutionResult>, Option<StoreChanges>),
}

fn now() -> u64 {
    chrono::Utc::now()
        .timestamp_millis()
        .try_into()
        .unwrap_or_default()
}

fn control(e: impl std::fmt::Display) -> Stop {
    Stop::Control(format!("Code Mode journal: {e}"))
}

fn divergence() -> Stop {
    Stop::Failed(
        "Code Mode replay diverged from the committed script history. No new calls were admitted."
            .into(),
    )
}

fn peer_observation(name: &str) -> bool {
    matches!(name, "session__list" | "session__answer")
}

struct Cursor {
    observed_peer: bool,
    effects: effects::Effects,
    revision: u64,
    position: u64,
    sequence: u32,
    time_ms: u64,
    pending: BTreeSet<RequestId>,
    receipts: BTreeMap<RequestId, u64>,
    acknowledged: u32,
    outputs: u32,
    projected: u32,
}

#[derive(Default)]
struct History {
    observed_peer: bool,
    effects: effects::Effects,
    projected: u32,
    revision: u64,
    unstarted: BTreeSet<RequestId>,
    interrupted: BTreeSet<RequestId>,
    ready: BTreeMap<RequestId, u64>,
    candidate: Option<(Box<ToolExecutionResult>, Option<StoreChanges>)>,
}

impl History {
    fn restore(
        &mut self,
        program: &super::ProgrammaticInvocationScope<'_>,
        output: &mut super::projection::Projection,
        read: impl Fn(u64) -> Result<Option<Record>, Stop>,
    ) -> Result<(), Stop> {
        while let Some(record) = read(self.revision + 1)? {
            self.revision += 1;
            match record {
                Record::Output(value) if !self.observed_peer => {
                    output.append(value).map_err(Stop::Failed)?;
                    self.projected += 1;
                }
                Record::Issued(id, _) => {
                    self.unstarted.insert(id);
                }
                Record::Dispatched(id, name) => {
                    self.unstarted.remove(&id);
                    self.observed_peer |= peer_observation(&name);
                    self.interrupted.insert(id);
                }
                Record::Completed {
                    id,
                    receipt,
                    artifacts,
                    todos,
                    deliveries,
                    ..
                } => {
                    self.effects.record_artifacts(id, &artifacts);
                    if let Some(text) = receipt {
                        self.effects.record(id, &text);
                    }
                    program
                        .restore_effects(id, todos, deliveries)
                        .map_err(Stop::Failed)?;
                }
                Record::Ready(id, _) => {
                    self.unstarted.remove(&id);
                    self.interrupted.remove(&id);
                    self.ready.insert(id, self.revision);
                }
                Record::Delivered { id, .. } => {
                    self.ready.remove(&id);
                }
                Record::Candidate(result, delta) if !self.observed_peer => {
                    self.candidate = Some((result, delta));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

pub(super) struct Replay<'a> {
    progress: &'a dyn crate::tools::executor::ProgressReporter,
    store: Arc<dyn ConversationStore>,
    owner: ToolCallOccurrenceRef,
    attempt: AttemptId,
    pub environment: Environment,
    deadline: Option<u64>,
    pub candidate: Option<(Box<ToolExecutionResult>, Option<StoreChanges>)>,
    unstarted: BTreeSet<RequestId>,
    interrupted: BTreeSet<RequestId>,
    ready: BTreeMap<RequestId, u64>,
    cursor: Mutex<Cursor>,
    waits: Arc<Mutex<BTreeSet<RequestId>>>,
    changed: Arc<Notify>,
}

impl<'a> Replay<'a> {
    pub fn start(
        authority: InvocationContext<'_>,
        program: &super::ProgrammaticInvocationScope<'_>,
        context: &super::ToolExecutionContext<'a>,
        output: &mut super::projection::Projection,
        code: &str,
        timeout: Option<std::time::Duration>,
    ) -> Result<Self, Stop> {
        let progress = context.progress;
        let attempt = context.attempt_id.expect("native attempt");
        let owner = context.canonical_occurrence.expect("native occurrence");
        let read = |seq| {
            authority
                .journal
                .script_transition(owner, seq)
                .map_err(control)?
                .map(|body| serde_json::from_str::<Record>(&body).map_err(control))
                .transpose()
        };
        let prior = read(2)?;
        let environment = match &prior {
            Some(Record::Start { environment, .. }) => *environment,
            None => Environment {
                start_ms: now(),
                seed: getrandom::u32().map_err(control)?,
            },
            _ => return Err(divergence()),
        };
        let deadline = timeout.map(|duration| {
            environment.start_ms.saturating_add(
                u64::try_from(duration.as_millis()).expect("bounded script timeout"),
            )
        });
        let start = Record::Start {
            attempt: attempt.clone(),
            turn: authority.turn,
            code: code.into(),
            store: authority.store.snapshot(),
            capabilities: serde_json::json!({"revision":authority.capability.snapshot().revision(),"selection":authority.directory.resumable_capabilities()}),
            environment,
            fingerprint: fingerprint().into(),
            deadline,
        };
        let mut history = History {
            revision: 2,
            ..History::default()
        };
        if let Some(original) = prior {
            progress.report(crate::tools::types::ToolProgress {
                message: Some("Resuming script".into()),
                ..Default::default()
            });
            history.restore(program, output, read)?;
            if original != start {
                return Err(Stop::Failed(
                    "Incompatible Code Mode execution environment or script".into(),
                ));
            }
        } else {
            authority
                .journal
                .commit_script_transition(
                    owner,
                    1,
                    vec![serde_json::to_string(&start).map_err(control)?],
                    None,
                )
                .map_err(control)?;
        }
        let History {
            observed_peer,
            effects,
            projected,
            revision,
            candidate,
            unstarted,
            interrupted,
            ready,
        } = history;
        Ok(Self {
            progress,
            deadline,
            candidate,
            unstarted,
            interrupted,
            ready,
            store: authority.journal.clone(),
            owner: owner.clone(),
            attempt: attempt.clone(),
            environment,
            cursor: Mutex::new(Cursor {
                observed_peer,
                effects,
                revision,
                position: if observed_peer { revision } else { 2 },
                sequence: 0,
                time_ms: environment.start_ms,
                pending: BTreeSet::new(),
                receipts: BTreeMap::new(),
                acknowledged: 0,
                outputs: 0,
                projected,
            }),
            waits: Arc::default(),
            changed: Arc::default(),
        })
    }

    pub fn verify_pending(&self) -> Result<(), Stop> {
        for &id in &self.interrupted {
            if !self
                .store
                .has_native_wait(&crate::durable::wait::WaitOwner {
                    attempt: self.attempt.clone(),
                    invocation: self.child(id),
                    direct: None,
                })
                .map_err(control)?
            {
                return Err(Stop::Unknown(format!(
                    "Code Mode child #{id} was dispatched without a recoverable result"
                )));
            }
        }
        for &id in &self.unstarted {
            if self
                .store
                .script_approval_requested(&self.child(id))
                .map_err(control)?
            {
                return Err(Stop::Failed(format!(
                    "Code Mode child #{id} lost its live approval before execution. The operation did not start."
                )));
            }
        }
        if self.cursor.lock().expect("script cursor").observed_peer {
            return Err(Stop::Failed("Session observations cannot be replayed. Check confirmed receipts before continuing.".into()));
        }
        Ok(())
    }

    fn child(&self, id: RequestId) -> ToolInvocationId {
        ToolInvocationId::Programmatic {
            attempt_id: self.attempt.clone(),
            parent: self.owner.clone(),
            child_sequence: id,
        }
    }

    pub fn wait(&self, id: RequestId) -> crate::runtime::wait::NativeWait {
        let waits = self.waits.clone();
        let changed = self.changed.clone();
        crate::runtime::wait::NativeWait::new(
            self.store.clone(),
            self.attempt.clone(),
            self.child(id),
            Arc::new(move |active| {
                let mut set = waits.lock().expect("native wait set");
                if active {
                    set.insert(id);
                } else {
                    set.remove(&id);
                }
                changed.notify_one();
            }),
        )
    }

    fn next(&self, c: &mut Cursor) -> Result<Option<Record>, Stop> {
        while c.position < c.revision {
            let body = self
                .store
                .script_transition(&self.owner, c.position + 1)
                .map_err(control)?
                .ok_or_else(divergence)?;
            let record = serde_json::from_str(&body).map_err(control)?;
            if let Record::Ready(id, _) = &record
                && c.receipts.insert(*id, c.position + 1).is_some()
            {
                return Err(divergence());
            }
            if !matches!(
                record,
                Record::Park(_)
                    | Record::Dispatched(..)
                    | Record::Completed { .. }
                    | Record::Chunk(_)
                    | Record::Ready(..)
            ) {
                return Ok(Some(record));
            }
            c.position += 1;
        }
        Ok(None)
    }

    fn observe(&self, c: &mut Cursor, record: &Record) -> Result<(), Stop> {
        if let Some(expected) = self.next(c)? {
            if expected != *record {
                return Err(divergence());
            }
        } else {
            self.store
                .commit_script_transition(
                    &self.owner,
                    c.revision,
                    vec![serde_json::to_string(record).map_err(control)?],
                    None,
                )
                .map_err(control)?;
            c.revision += 1;
            match record {
                Record::Issued(..) => crate::runtime::process_death::reach("after:script_issued"),
                Record::Dispatched(..) => {
                    crate::runtime::process_death::reach("after:script_dispatch_intent");
                }
                Record::Delivered { .. } => {
                    crate::runtime::process_death::reach("after:script_delivery");
                }
                Record::Candidate(..) => {
                    crate::runtime::process_death::reach("after:script_candidate");
                }
                _ => {}
            }
        }
        c.position += 1;
        Ok(())
    }

    pub fn reattaching(&self, id: u32) -> bool {
        self.interrupted.contains(&id)
    }

    pub fn receipt(&self, id: u32) -> Result<Option<Reply>, Stop> {
        if self
            .cursor
            .lock()
            .expect("script cursor")
            .effects
            .user_input
        {
            return Err(Stop::UserInput);
        }
        let Some(seq) = self.ready.get(&id) else {
            return Ok(None);
        };
        self.read_receipt(id, *seq).map(Some)
    }

    fn read_receipt(&self, id: RequestId, seq: u64) -> Result<Reply, Stop> {
        let body = self
            .store
            .script_transition(&self.owner, seq)
            .map_err(control)?
            .ok_or_else(divergence)?;
        match serde_json::from_str(&body).map_err(control)? {
            Record::Ready(key, receipt) if key == id => receipt.resolve(seq, |revision| {
                self.store
                    .script_transition(&self.owner, revision)
                    .map_err(control)?
                    .ok_or_else(divergence)
            }),
            _ => Err(divergence()),
        }
    }

    pub fn ready(&self, id: u32, reply: &Reply) -> Result<(), Stop> {
        let mut c = self.cursor.lock().expect("script cursor");
        if self.next(&mut c)?.is_some() || !c.pending.contains(&id) {
            return Err(divergence());
        }
        let rows = content::encode(id, reply)?;
        let count = rows.len() as u64;
        self.store
            .commit_script_transition(&self.owner, c.revision, rows, None)
            .map_err(control)?;
        c.revision += count;
        c.position += count;
        crate::runtime::process_death::reach("after:script_ready");
        if c.effects.user_input {
            return Err(Stop::UserInput);
        }
        Ok(())
    }

    pub fn native(
        &self,
        id: u32,
        tool: &crate::tools::types::ToolDefinition,
        fact: &super::NativeInvocationFact,
    ) -> Result<(), crate::tools::invocation::InvocationControlFailure> {
        let record = match fact {
            super::NativeInvocationFact::Started => Record::Dispatched(id, tool.name.clone()),
            super::NativeInvocationFact::Completed { status, result } => Record::Completed {
                receipt: result
                    .as_deref()
                    .and_then(|result| effects::receipt(tool, result)),
                id,
                status: status.clone(),
                artifacts: result
                    .as_ref()
                    .map_or_else(Vec::new, |r| r.artifacts.clone()),
                todos: result
                    .as_ref()
                    .map_or_else(Vec::new, |r| r.todo_effects.clone()),
                deliveries: result
                    .as_ref()
                    .map_or_else(Vec::new, |r| r.deliveries.clone()),
            },
            _ => return Ok(()),
        };
        let mut c = self.cursor.lock().expect("script cursor");
        if let Record::Dispatched(_, name) = &record {
            c.observed_peer |= peer_observation(name);
        }
        if let Record::Completed {
            receipt, artifacts, ..
        } = &record
        {
            c.effects.record_artifacts(id, artifacts);
            if let Some(text) = receipt {
                c.effects.record(id, text);
            }
        }
        self.observe(&mut c, &record).map_err(|stop| {
            crate::tools::invocation::InvocationControlFailure::Authority(match stop {
                Stop::Control(reason) => reason,
                _ => "Code Mode native admission diverged".into(),
            })
        })
    }

    pub fn attach_effects(&self, result: &mut ToolExecutionResult) {
        self.cursor
            .lock()
            .expect("script cursor")
            .effects
            .attach(result);
    }

    pub fn summary(&self) -> Result<String, Stop> {
        use crate::tools::types::ToolExecutionStatus as Status;
        use std::fmt::Write;
        let mut rows = Vec::new();
        let mut unknown = false;
        let mut omitted = false;
        for i in 3..=self.cursor.lock().expect("script cursor").revision {
            let body = self
                .store
                .script_transition(&self.owner, i)
                .map_err(control)?
                .ok_or_else(divergence)?;
            match serde_json::from_str::<Record>(&body).map_err(control)? {
                Record::Dispatched(id, name) => {
                    if rows.len() < 16 {
                        rows.push((id, name, "unconfirmed"));
                    } else {
                        omitted = true;
                    }
                }
                Record::Completed { id, status, .. } => {
                    unknown |= matches!(status, Status::OutcomeUnknown { .. });
                    if let Some(row) = rows.iter_mut().find(|r| r.0 == id) {
                        row.2 = match status {
                            Status::Success => "completed",
                            Status::Denied { .. } => "denied",
                            Status::Failed { .. } => "failed",
                            Status::Cancelled { .. } => "cancelled",
                            Status::TimedOut => "timed out",
                            Status::OutcomeUnknown { .. } => "outcome unknown",
                        };
                    }
                }
                _ => {}
            }
        }
        if rows.is_empty() {
            return Ok("No tool calls were made. Fix the script and try again.\n".into());
        }
        let mut text =
            String::from("Tool calls before failure (external effects were not rolled back):\n");
        if rows.iter().any(|(_, _, status)| *status == "completed") {
            text.push_str("Reuse any results already in Output. Do not repeat completed actions. Retry only missing work.\n");
        }
        if unknown {
            text.push_str("Verify unknown outcomes before retrying any affected call.\n");
        }
        for (id, name, status) in rows {
            let _ = writeln!(text, "#{id} {name:.80} {status}");
        }
        if omitted {
            text.push_str("Additional calls omitted.\n");
        }
        Ok(text)
    }

    pub fn output(&self, value: &Output) -> Result<bool, Stop> {
        let mut c = self.cursor.lock().expect("script cursor");
        self.observe(&mut c, &Record::Output(value.clone()))?;
        c.outputs += 1;
        if c.outputs <= c.projected {
            return Ok(false);
        }
        c.projected = c.outputs;
        Ok(true)
    }

    pub fn candidate(
        &self,
        result: &ToolExecutionResult,
        changes: Option<StoreChanges>,
    ) -> Result<(), Stop> {
        let mut c = self.cursor.lock().expect("script cursor");
        self.observe(
            &mut c,
            &Record::Candidate(Box::new(result.clone()), changes),
        )
    }
}
impl Controller for Replay<'_> {
    fn completion_order(&self, id: RequestId) -> Option<u64> {
        self.ready.get(&id).copied()
    }
    fn deadline(&self) -> Option<tokio::time::Instant> {
        self.deadline.map(|end| {
            tokio::time::Instant::now()
                + std::time::Duration::from_millis(end.saturating_sub(now()))
        })
    }
    fn issued(&self, id: RequestId, request: &Request) -> Result<(), Stop> {
        let mut c = self.cursor.lock().expect("script cursor");
        self.observe(&mut c, &Record::Issued(id, request.clone()))?;
        if !c.pending.insert(id) {
            return Err(divergence());
        }
        Ok(())
    }

    fn checkpoint(&self, frontier: Frontier, terminal: bool) -> Result<(), Stop> {
        let mut c = self.cursor.lock().expect("script cursor");
        if frontier.delivered != c.sequence || frontier.outputs != c.outputs {
            return Err(divergence());
        }
        self.observe(&mut c, &Record::Frontier(frontier, terminal))?;
        c.acknowledged = frontier.issued;
        if terminal && self.next(&mut c)?.is_some() {
            return Err(divergence());
        }
        Ok(())
    }

    fn delivery(&self, id: RequestId, reply: Reply) -> Result<Delivery, Stop> {
        let mut c = self.cursor.lock().expect("script cursor");
        if !c.pending.remove(&id) {
            return Err(divergence());
        }
        let delivery = Delivery {
            id,
            sequence: c.sequence + 1,
            time_ms: now().max(c.time_ms),
            reply,
        };
        self.observe(
            &mut c,
            &Record::Delivered {
                id,
                sequence: delivery.sequence,
                time_ms: delivery.time_ms,
            },
        )?;
        c.receipts.remove(&id);
        c.sequence = delivery.sequence;
        c.time_ms = delivery.time_ms;
        Ok(delivery)
    }

    fn replay(&self) -> Result<Option<Delivery>, Stop> {
        let mut c = self.cursor.lock().expect("script cursor");
        let d = match self.next(&mut c)? {
            Some(Record::Delivered {
                id,
                sequence,
                time_ms,
            }) => {
                let revision = c.receipts.remove(&id).ok_or_else(divergence)?;
                Delivery {
                    id,
                    sequence,
                    time_ms,
                    reply: self.read_receipt(id, revision)?,
                }
            }
            None => return Ok(None),
            _ => return Err(divergence()),
        };
        if d.sequence != c.sequence + 1 || d.time_ms < c.time_ms || !c.pending.remove(&d.id) {
            return Err(divergence());
        }
        c.position += 1;
        c.sequence = d.sequence;
        c.time_ms = d.time_ms;
        Ok(Some(d))
    }

    fn dispatch(&self, id: RequestId) -> Result<bool, Stop> {
        let mut c = self.cursor.lock().expect("script cursor");
        if self.next(&mut c)?.is_some() || id > c.acknowledged || !c.pending.contains(&id) {
            return Err(divergence());
        }
        Ok(true)
    }

    fn park(&self) -> Result<bool, Stop> {
        let mut c = self.cursor.lock().expect("script cursor");
        let waits = self.waits.lock().expect("native wait set");
        if c.observed_peer
            || c.pending.is_empty()
            || c.pending != *waits
            || c.position != c.revision
            || c.pending.last().is_some_and(|id| *id > c.acknowledged)
        {
            return Ok(false);
        }
        let dependencies = ParkDependencies {
            attempt: self.attempt.clone(),
            children: waits.iter().map(|id| self.child(*id)).collect(),
        };
        let park = Record::Park(waits.iter().copied().collect());
        let committed = self
            .store
            .commit_script_transition(
                &self.owner,
                c.revision,
                vec![serde_json::to_string(&park).map_err(control)?],
                Some(dependencies),
            )
            .map_err(control)?;
        if committed {
            crate::runtime::process_death::reach("after:script_park");
            c.revision += 1;
            c.position += 1;
            drop(waits);
            drop(c);
            self.progress.report(crate::tools::types::ToolProgress {
                message: Some("Waiting for a tool".into()),
                ..Default::default()
            });
        }
        Ok(committed)
    }

    fn changed(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.changed.notified())
    }

    fn restart(&self) -> Result<(), Stop> {
        let mut c = self.cursor.lock().expect("script cursor");
        c.position = 2;
        c.time_ms = self.environment.start_ms;
        c.sequence = 0;
        c.outputs = 0;
        c.acknowledged = 0;
        c.pending.clear();
        c.receipts.clear();
        drop(c);
        self.progress.report(crate::tools::types::ToolProgress {
            message: Some("Resuming script".into()),
            ..Default::default()
        });
        Ok(())
    }
}
