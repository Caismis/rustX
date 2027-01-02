mod content;
mod effects;

use super::{
    InvocationContext,
    bridge::{Controller, Stop},
};
use crate::runtime::identity::AttemptId;
use futures_util::future::BoxFuture;
use rustx_code_mode_protocol::{
    Delivery, Environment, Frontier, Output, Reply, Request, RequestId, StoreChanges, fingerprint,
};
use rustx_session::script::ParkDependencies;
use rustx_transcript::tools::types::{ToolExecutionResult, ToolInvocationId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use {
    rustx_transcript::message::content::FileReference,
    rustx_transcript::message::types::ToolCallOccurrenceRef,
};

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
        status: rustx_transcript::tools::types::ToolExecutionStatus,
        todos: Vec<rustx_transcript::tools::todo::TodoEffect>,
        deliveries: Vec<rustx_transcript::tools::session_files::SessionFileReference>,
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

#[derive(Default)]
struct CallSummary {
    rows: Vec<(RequestId, String, &'static str)>,
    unknown: bool,
    omitted: bool,
}

impl CallSummary {
    fn record(&mut self, record: &Record) {
        use rustx_transcript::tools::types::ToolExecutionStatus as Status;
        match record {
            Record::Dispatched(id, name) => {
                if self.rows.len() < 16 {
                    self.rows.push((*id, name.clone(), "unconfirmed"));
                } else {
                    self.omitted = true;
                }
            }
            Record::Completed { id, status, .. } => {
                self.unknown |= matches!(status, Status::OutcomeUnknown { .. });
                if let Some(row) = self.rows.iter_mut().find(|r| r.0 == *id) {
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

    fn render(&self) -> String {
        use std::fmt::Write;
        if self.rows.is_empty() {
            return "No tool calls were made. Fix the script and try again.\n".into();
        }
        let mut text =
            String::from("Tool calls before failure (external effects were not rolled back):\n");
        if self
            .rows
            .iter()
            .any(|(_, _, status)| *status == "completed")
        {
            text.push_str("Reuse any results already in Output. Do not repeat completed actions. Retry only missing work.\n");
        }
        if self.unknown {
            text.push_str("Verify unknown outcomes before retrying any affected call.\n");
        }
        for (id, name, status) in &self.rows {
            let _ = writeln!(text, "#{id} {name:.80} {status}");
        }
        if self.omitted {
            text.push_str("Additional calls omitted.\n");
        }
        text
    }
}

#[derive(Default)]
struct Page {
    first: u64,
    rows: Vec<String>,
}

impl Page {
    fn get(
        &mut self,
        store: &rustx_session::Session,
        owner: &ToolCallOccurrenceRef,
        seq: u64,
    ) -> Result<Option<&str>, Stop> {
        if seq < self.first || seq - self.first >= self.rows.len() as u64 {
            self.rows = store.script_transition_page(owner, seq).map_err(control)?;
            self.first = seq;
        }
        Ok(self
            .rows
            .get(usize::try_from(seq - self.first).expect("offset within the loaded page"))
            .map(String::as_str))
    }
}

struct Cursor {
    page: Page,
    summary: CallSummary,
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
    summary: CallSummary,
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
        mut read: impl FnMut(u64) -> Result<Option<Record>, Stop>,
    ) -> Result<(), Stop> {
        while let Some(record) = read(self.revision + 1)? {
            self.revision += 1;
            self.summary.record(&record);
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
    progress: &'a dyn rustx_host::tools::ProgressReporter,
    store: Arc<rustx_session::Session>,
    owner: ToolCallOccurrenceRef,
    attempt: AttemptId,
    pub environment: Environment,
    deadline: Option<u64>,
    pub candidate: Option<(Box<ToolExecutionResult>, Option<StoreChanges>)>,
    unstarted: BTreeSet<RequestId>,
    interrupted: BTreeSet<RequestId>,
    ready: BTreeMap<RequestId, u64>,
    approvals: BTreeMap<RequestId, Arc<rustx_session::wait::ApprovalWait>>,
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
        let mut page = Page::default();
        let mut read = |seq| {
            page.get(authority.journal, owner, seq)?
                .map(|body| serde_json::from_str::<Record>(body).map_err(control))
                .transpose()
        };
        let prior = read(1)?;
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
            revision: 1,
            ..History::default()
        };
        if let Some(original) = prior {
            progress.report(rustx_transcript::tools::types::ToolProgress {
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
                .begin_script(
                    owner,
                    attempt,
                    context.canonical_call_id.as_ref().ok_or_else(divergence)?,
                    serde_json::to_string(&start).map_err(control)?,
                )
                .map_err(control)?;
        }
        let History {
            summary,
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
            approvals: BTreeMap::new(),
            cursor: Mutex::new(Cursor {
                page,
                summary,
                observed_peer,
                effects,
                revision,
                position: if observed_peer { revision } else { 1 },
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

    pub fn verify_pending(&mut self) -> Result<(), Stop> {
        for &id in &self.interrupted {
            if !self
                .store
                .has_native_wait(&rustx_session::wait::WaitOwner {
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
            let owner = rustx_session::wait::WaitOwner {
                attempt: self.attempt.clone(),
                invocation: self.child(id),
                direct: None,
            };
            if let Some(wait) = self.store.pending_approval(&owner).map_err(control)? {
                self.approvals.insert(id, Arc::new(wait));
            } else if self
                .store
                .script_approval_requested(&owner.invocation)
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
        let mut wait = crate::runtime::wait::NativeWait::new(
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
        );
        wait.previous_approval = self.approvals.get(&id).cloned();
        wait
    }

    fn next(&self, c: &mut Cursor) -> Result<Option<Record>, Stop> {
        while c.position < c.revision {
            let body = c
                .page
                .get(&self.store, &self.owner, c.position + 1)?
                .ok_or_else(divergence)?;
            let record = serde_json::from_str(body).map_err(control)?;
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
            c.summary.record(record);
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

    pub fn already_emitted(&self, id: u32, fact: &super::NativeInvocationFact) -> bool {
        use super::NativeInvocationFact;
        match fact {
            NativeInvocationFact::Prepared { .. } => {
                self.interrupted.contains(&id) || self.approvals.contains_key(&id)
            }
            // A child parked at approval still owes its first dispatch record.
            NativeInvocationFact::Started => self.interrupted.contains(&id),
            _ => false,
        }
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
            Record::Ready(key, receipt) if key == id => {
                let mut page = Page::default();
                receipt.resolve(seq, |revision| {
                    page.get(&self.store, &self.owner, revision)?
                        .map(str::to_owned)
                        .ok_or_else(divergence)
                })
            }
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
        tool: &rustx_transcript::tools::types::ToolDefinition,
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

    pub fn summary(&self) -> String {
        self.cursor.lock().expect("script cursor").summary.render()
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
            self.progress
                .report(rustx_transcript::tools::types::ToolProgress {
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
        c.position = 1;
        c.time_ms = self.environment.start_ms;
        c.sequence = 0;
        c.outputs = 0;
        c.acknowledged = 0;
        c.pending.clear();
        c.receipts.clear();
        drop(c);
        self.progress
            .report(rustx_transcript::tools::types::ToolProgress {
                message: Some("Resuming script".into()),
                ..Default::default()
            });
        Ok(())
    }
}
