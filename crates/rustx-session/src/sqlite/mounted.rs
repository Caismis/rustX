//! One transcript window per live session. Writers enqueue only after commit.
//! A cold read covers the first listener, a missed prefix or an older requested cut.
use super::observation_tools::code_mode;
use super::{
    SessionReader, StoreError, observation_checkpoint, observation_response::MountedAttempt,
    observation_statistics::MountedStatistics,
};
use crate::observation::{
    CheckpointHead, MessageHeader, NativeToolObservationPage, ObservationEventWitness,
    ObservationReadCut, OccupancyObservation, RequestReadSummary, ResponsePage, ResponsePageItem,
    TranscriptHeader, TranscriptHeaderPage,
};
use crate::presentation::JOURNAL_WINDOW;
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock, Weak};

#[derive(Default)]
pub(super) struct Followers(OnceLock<Mutex<Weak<MountedView>>>);

/// Held only while a client follows this conversation.
#[derive(Default)]
pub struct MountedView {
    commits: Mutex<VecDeque<Arc<Commit>>>,
    window: Mutex<Option<Window>>,
}

#[derive(Default)]
struct Commit {
    events: Vec<Fact>,
    batches: Vec<Arc<crate::CanonicalObservationBatch>>,
    requests: Vec<(u64, RequestReadSummary)>,
    proposals: Vec<NativeToolObservationPage>,
}

struct Fact {
    event: RuntimeEventEnvelope,
    trace_total: u64,
    prompt: Option<u64>,
    transcript: Option<Vec<u8>>,
    occupancy: Option<OccupancyObservation>,
    tool: Option<ObservationEventWitness>,
}

pub(super) struct Changes {
    view: Arc<MountedView>,
    commit: Commit,
    child_budget: usize,
}

impl Followers {
    fn active(&self) -> Option<Arc<MountedView>> {
        self.0.get()?.lock().expect("view followers").upgrade()
    }

    pub(super) fn capture(&self) -> Option<Box<Changes>> {
        Some(Box::new(Changes {
            child_budget: super::observation_tools::HEADER_BUDGET,
            view: self.active()?,
            commit: Commit::default(),
        }))
    }
}

impl Changes {
    pub(super) fn event(
        &mut self,
        event: &RuntimeEventEnvelope,
        bytes: usize,
        trace_total: u64,
        prompt: Option<u64>,
        transcript: Option<Vec<u8>>,
        witness: Option<&ObservationEventWitness>,
    ) {
        if self.commit.events.len() == JOURNAL_WINDOW {
            return;
        }
        if bytes > super::observation_event::INLINE_LIMIT {
            match &event.event {
                RuntimeEvent::ToolExecutionCompleted { .. } => {}
                RuntimeEvent::NativeToolInvocation {
                    invocation_id:
                        rustx_transcript::tools::types::ToolInvocationId::Programmatic { .. },
                    ..
                } if bytes <= self.child_budget => self.child_budget -= bytes,
                _ => return,
            }
        }
        self.commit.events.push(Fact {
            event: event.clone(),
            trace_total,
            prompt,
            transcript,
            occupancy: witness.and_then(|w| w.occupancy.clone()),
            tool: event.tool_occurrence.as_ref().and(witness).cloned(),
        });
    }

    pub(super) fn messages(&mut self, batch: &Arc<crate::CanonicalObservationBatch>) {
        if self.commit.batches.len() < JOURNAL_WINDOW {
            self.commit.batches.push(batch.clone());
        }
    }

    pub(super) fn request(&mut self, sequence: u64, summary: &RequestReadSummary) {
        if self.commit.requests.len() < JOURNAL_WINDOW {
            self.commit.requests.push((sequence, summary.clone()));
        }
    }

    pub(super) fn tools(&mut self, page: NativeToolObservationPage) {
        if self.commit.proposals.len() < JOURNAL_WINDOW {
            self.commit.proposals.push(page);
        }
    }

    pub(super) fn publish(self) {
        if self.commit.events.is_empty() && self.commit.batches.is_empty() {
            return;
        }
        let mut queue = self.view.commits.lock().expect("view commits");
        if queue.len() == JOURNAL_WINDOW {
            queue.pop_front();
        }
        queue.push_back(Arc::new(self.commit));
    }
}

impl MountedView {
    // A slow reader never holds the writer queue across folding, SQLite or publication.
    fn take_through(&self, cut: &ObservationReadCut) -> VecDeque<Arc<Commit>> {
        let mut queue = self.commits.lock().expect("view commits");
        let mut taken = VecDeque::new();
        while let Some(commit) = queue.front() {
            if commit
                .events
                .last()
                .is_some_and(|f| f.event.sequence > cut.read.journal)
                || commit
                    .batches
                    .last()
                    .is_some_and(|b| b.last_position > cut.ledger_through)
            {
                taken.push_back(commit.clone());
                break;
            }
            taken.push_back(queue.pop_front().expect("committed batch"));
        }
        taken
    }
}

impl SessionReader {
    pub fn mount_view(&self) -> Arc<MountedView> {
        let mut registration = self
            .conn
            .view
            .0
            .get_or_init(Mutex::default)
            .lock()
            .expect("view followers");
        if let Some(current) = registration.upgrade() {
            return current;
        }
        let view = Arc::new(MountedView::default());
        *registration = Arc::downgrade(&view);
        view
    }

    pub fn try_live_checkpoint_head(
        &self,
        cut: &ObservationReadCut,
        through: u64,
        limit: usize,
    ) -> Result<Option<CheckpointHead>, StoreError> {
        let Some(view) = self
            .conn
            .view
            .active()
            .filter(|_| through == cut.read.journal)
        else {
            return Ok(None);
        };
        let mut window = view.window.lock().expect("mounted transcript");
        if let Some(previous) = window.as_ref() {
            if previous.page.cut.read.journal > through || previous.limit != limit {
                return Ok(None);
            }
            if previous.page.cut == *cut {
                return Ok(Some(previous.head.clone()));
            }
        }
        if let Some(mut active) = window.take() {
            let commits = view.take_through(cut);
            if active.advance(cut, &commits)? {
                let head = active.head.clone();
                *window = Some(active);
                return Ok(Some(head));
            }
        }
        Ok(None)
    }

    pub fn live_checkpoint_head(
        &self,
        cut: &ObservationReadCut,
        through: u64,
        limit: usize,
        retired: &dyn Fn() -> bool,
    ) -> Result<CheckpointHead, StoreError> {
        let Some(view) = self
            .conn
            .view
            .active()
            .filter(|_| through == cut.read.journal)
        else {
            return self.observation_checkpoint_head(cut, through, limit, retired);
        };
        let mut window = view.window.lock().expect("mounted transcript");
        if retired() {
            return Err(StoreError::ObservationCutExpired);
        }
        if let Some(previous) = window.as_ref() {
            if previous.page.cut.read.journal > through || previous.limit != limit {
                drop(window);
                return self.observation_checkpoint_head(cut, through, limit, retired);
            }
            if previous.page.cut == *cut {
                return Ok(previous.head.clone());
            }
        }
        if let Some(mut active) = window.take() {
            let commits = view.take_through(cut);
            if active.advance(cut, &commits)? {
                let head = active.head.clone();
                *window = Some(active);
                return Ok(head);
            }
        }
        let (head, seed) = self.read_checkpoint_window(cut, through, limit, retired, true)?;
        view.take_through(cut);
        *window = seed;
        Ok(head)
    }
}

pub(super) struct Window {
    limit: usize,
    page: TranscriptHeaderPage,
    head: CheckpointHead,
    items: BTreeMap<u64, ResponsePageItem>,
    owned: Vec<crate::observation::ResponsePageSelection>,
    statistics: MountedStatistics,
    recovery: super::observation_model_recovery::Recovery,
    attempt: MountedAttempt,
    request: Option<(u64, RequestReadSummary)>,
    tools: BTreeMap<u64, NativeToolObservationPage>,
    starts: code_mode::WindowStarts,
}

fn unassigned_prompt(
    db: &super::Connection,
    through: u64,
) -> Result<Option<(u64, Option<rustx_identity::MessageId>)>, StoreError> {
    use super::{OptionalExtension, statements::FixedStatements};
    db.query_row_cached(
        "SELECT message_ordinal, header_json->>'$.identity' FROM conversation_entries
         WHERE message_ordinal=(
             SELECT observation_turn_prompt FROM entries INDEXED BY entries_journal_observation_turn_prompt_idx
             WHERE conversation_id=rustx_conversation_row() AND attempt_key IS NULL AND observation_turn_prompt IS NOT NULL
               AND wire_sequence>coalesce((SELECT last_closed_start FROM conversations WHERE rowid=rustx_conversation_row()),0)
               AND wire_sequence<=?1 ORDER BY wire_sequence LIMIT 1)",
        [through], |row| Ok((row.get(0)?,row.get::<_,Option<String>>(1)?.map(rustx_identity::MessageId::new))),
    ).optional().map_err(|e|super::sqlite_error(&e,"unassigned prompt"))
}

impl Window {
    pub(super) fn new(
        limit: usize,
        page: TranscriptHeaderPage,
        head: CheckpointHead,
        items: BTreeMap<u64, ResponsePageItem>,
        statistics: MountedStatistics,
        evidence: super::observation::PageEvidence,
    ) -> Self {
        Self {
            limit,
            page,
            head,
            items,
            statistics,
            recovery: evidence.recovery,
            owned: Vec::new(),
            attempt: MountedAttempt::default(),
            request: None,
            tools: evidence.tools,
            starts: evidence.starts,
        }
    }

    pub(super) fn resume(
        &mut self,
        db: &super::Connection,
        seed: Option<MountedAttempt>,
        selections: &[crate::observation::ResponsePageSelection],
    ) -> Result<(), StoreError> {
        let through = self.page.cut.read.journal;
        let Some(active) = self.statistics.active() else {
            let last_terminal = seed
                .and_then(|a| a.counts.process)
                .and_then(|p| p.native_terminal);
            if through != 0 && self.page.cut.ledger_through > 0 && last_terminal != Some(through) {
                self.attempt.retry = unassigned_prompt(db, through)?;
            }
            return Ok(());
        };
        let attempt = match seed.filter(|a| {
            a.counts
                .process
                .as_ref()
                .and_then(|p| p.attempt_id.as_ref())
                == Some(active)
        }) {
            Some(attempt) => attempt,
            None => {
                super::observation_members::page(
                    db,
                    &[active.as_str()].into(),
                    through,
                    None,
                    |_| Ok(()),
                )?
                .remove(active.as_str())
                .ok_or_else(|| super::storage("active attempt unavailable"))?
                .1
            }
        };
        self.owned = selections
            .iter()
            .filter(|s| {
                self.items
                    .get(&s.cursor)
                    .and_then(|item| item.process.as_ref())
                    .is_some_and(|process| {
                        process.attempt_id.as_ref() == Some(active) && process.ended_at.is_none()
                    })
            })
            .cloned()
            .collect();
        if let Some(sequence) = attempt.execution.summary.last_request_sequence
            && let Some(start) = super::journal::find_event_at_sequence(db, sequence)?
            && let RuntimeEvent::ModelRequestStarted { request_id, .. } = &start.event
        {
            if self.recovery.latest().is_none() {
                self.recovery.push(&start, None)?;
            }
            self.request = Some((
                sequence,
                super::observation_request_summary::read(db, request_id, through)?,
            ));
        }
        self.attempt = attempt;
        Ok(())
    }

    fn advance(
        &mut self,
        cut: &ObservationReadCut,
        commits: &VecDeque<Arc<Commit>>,
    ) -> Result<bool, StoreError> {
        let start = self.page.cut.read.journal;
        let mut journal = start;
        let mut ledger = self.page.cut.ledger_through;
        let previous = self.page.headers.len();
        if cut.inherited_through != self.page.cut.inherited_through
            || cut.read.conversation_id != self.page.cut.read.conversation_id
        {
            return Ok(false);
        }
        for commit in commits {
            for batch in &commit.batches {
                if batch.last_position <= ledger || batch.first_position > cut.ledger_through {
                    continue;
                }
                if batch.source_unavailable
                    || batch.first_position != ledger + 1
                    || batch.last_position > cut.ledger_through
                    || batch.count != batch.head.len() as u64
                {
                    return Ok(false);
                }
                ledger = batch.last_position;
                if !self.append_batch(commit, batch) {
                    return Ok(false);
                }
            }
            for fact in &commit.events {
                let event = &fact.event;
                if event.sequence <= start || event.sequence > cut.read.journal {
                    continue;
                }
                if !self.statistics.push(event)? || !self.event(commit, fact)? {
                    return Ok(false);
                }
                let mut terminal_cursor = None;
                if let Some(bytes) = &fact.transcript {
                    let header: TranscriptHeader = serde_json::from_slice(bytes)
                        .map_err(|error| super::storage(error.to_string()))?;
                    let owned = header.reference_kind == "attempt_terminal";
                    if owned {
                        terminal_cursor = Some(header.cursor.into());
                    }
                    self.push(header, owned);
                }
                if self.attempt.ended() {
                    self.recovery.close(event, terminal_cursor);
                    if !self.decorate(cut)? {
                        return Ok(false);
                    }
                    self.attempt = MountedAttempt::default();
                    self.owned.clear();
                    self.request = None;
                }
                journal = event.sequence;
                self.head.trace_total = fact.trace_total;
            }
        }
        if journal != cut.read.journal
            || ledger != cut.ledger_through
            || self.page.total + (self.page.headers.len() - previous) as u64 != cut.transcript_total
        {
            return Ok(false);
        }
        self.page.headers.sort_by_key(|h| h.cursor);
        self.page
            .headers
            .drain(..self.page.headers.len().saturating_sub(self.limit));
        let first = self.page.headers.first().map_or(0, |h| h.cursor.get());
        self.page.model_recovery = self.recovery.view(cut, first).map(Arc::new);
        self.owned.retain(|s| s.cursor >= first);
        self.items.retain(|&cursor, _| cursor >= first);
        self.starts.retain(|&(cursor, _), _| cursor >= first);
        self.tools.retain(|&cursor, _| cursor >= first);
        self.page.cut = cut.clone();
        self.page.total = cut.transcript_total;
        self.page.next_cursor =
            (self.page.total > self.page.headers.len() as u64).then(|| self.page.headers[0].cursor);
        if !self.decorate(cut)? {
            return Ok(false);
        }
        self.render()
    }

    fn append_batch(&mut self, commit: &Commit, batch: &crate::CanonicalObservationBatch) -> bool {
        for message in &batch.head {
            if let Some(cursor) = message.transcript_cursor {
                let mut message = message.clone();
                if message.tool_call_count > 0 {
                    let Some(page) = commit
                        .proposals
                        .iter()
                        .find(|page| message.locator.as_ref() == Some(&page.locator))
                    else {
                        return false;
                    };
                    self.tools.insert(cursor.get(), page.clone());
                    message.tool_calls.clear();
                    message
                        .content
                        .retain(|b| b.path.first().is_none_or(|field| field != "tool_calls"));
                }
                let owned = matches!(message.role.as_str(), "assistant" | "tool");
                let id = message
                    .identity
                    .as_ref()
                    .map_or_else(String::new, |id| id.as_str().to_owned());
                let header = super::observation::transcript_message_header(
                    cursor,
                    "message".into(),
                    id,
                    message,
                );
                self.push(header, owned);
            }
        }
        for result in &batch.tool_results {
            if let Some(slot) = self.tool(&result.occurrence) {
                slot.association.result = batch
                    .head
                    .iter()
                    .find(|h| h.ledger_position == Some(result.result_ledger_position))
                    .cloned();
                slot.committed_result = Some(crate::observation::NativeToolResultHeader {
                    content_total: result.content_total,
                    result_deferred: result.result_deferred,
                    result: result.result.clone(),
                });
            }
        }
        true
    }

    fn programmatic(
        &mut self,
        event: &RuntimeEventEnvelope,
        parent: &rustx_transcript::message::types::ToolCallOccurrenceRef,
        child_sequence: u32,
        child_fact: &rustx_transcript::tools::invocation::NativeInvocationFact,
    ) -> Result<bool, StoreError> {
        let Some((&cursor, page)) = self
            .tools
            .iter_mut()
            .find(|(_, page)| page.message_id.as_ref() == Some(&parent.assistant_message_id))
        else {
            return Ok(!self.tools.values().any(|page| page.message_id.is_none()));
        };
        let Some(view) = page
            .headers
            .iter_mut()
            .find(|h| h.association.block_index == parent.block_index)
            .and_then(|h| h.code_mode.as_mut())
        else {
            return Ok(true);
        };
        let starts = self
            .starts
            .entry((cursor, parent.block_index.get()))
            .or_default();
        code_mode::advance(view, starts, event, parent, child_sequence, child_fact)
    }

    fn tool_event(&mut self, fact: &Fact) {
        let Some(slot) = fact
            .event
            .tool_occurrence
            .as_ref()
            .and_then(|occurrence| self.tool(occurrence))
        else {
            return;
        };
        match &fact.event.event {
            RuntimeEvent::ToolExecutionSettlementControlFailed { reason, .. } => {
                if let Some(view) = slot.code_mode.as_mut() {
                    view.control_failure = Some(code_mode::preview(reason));
                }
            }
            RuntimeEvent::ToolCallRequested { .. } | RuntimeEvent::ToolExecutionStarted { .. } => {
                slot.started.clone_from(&fact.tool);
            }
            RuntimeEvent::ToolExecutionCompleted { .. }
            | RuntimeEvent::ToolExecutionFailed { .. } => slot.terminal.clone_from(&fact.tool),
            _ => {}
        }
    }

    fn event(&mut self, commit: &Commit, fact: &Fact) -> Result<bool, StoreError> {
        let event = &fact.event;
        let mut assistant = None;
        if let Some(prompt) = fact.prompt
            && self.attempt.retry.is_none()
        {
            let Some(header) = commit.message(prompt) else {
                return Ok(false);
            };
            self.attempt.retry = Some((prompt, header.identity.clone()));
        }
        match &event.event {
            RuntimeEvent::ModelRequestStarted {
                owner: rustx_model::snapshot::ModelRequestOwner::Agent { .. },
                ..
            } => {
                self.request = commit
                    .requests
                    .iter()
                    .find(|(seq, _)| *seq == event.sequence)
                    .cloned();
            }
            RuntimeEvent::ModelRequestCompleted {
                owner: rustx_model::snapshot::ModelRequestOwner::Agent { .. },
                usage: Some(usage),
                ..
            }
            | RuntimeEvent::ModelRequestFailed {
                owner: rustx_model::snapshot::ModelRequestOwner::Agent { .. },
                usage: Some(usage),
                ..
            } => {
                if let Some(tokens) = usage.input_tokens {
                    let Some((sequence, summary)) = &self.request else {
                        return Ok(false);
                    };
                    self.head.occupancy =
                        super::observation_request_summary::occupancy_from_summary(
                            summary, *sequence, tokens,
                        );
                }
            }
            RuntimeEvent::AssistantMessageCommitted { message_id, .. } => {
                assistant = commit
                    .batches
                    .iter()
                    .flat_map(|b| &b.head)
                    .find(|h| h.identity.as_ref() == Some(message_id));
            }
            RuntimeEvent::NativeToolInvocation {
                invocation_id:
                    rustx_transcript::tools::types::ToolInvocationId::Programmatic {
                        parent,
                        child_sequence,
                        ..
                    },
                fact: child_fact,
                ..
            } => {
                if !self.programmatic(event, parent, *child_sequence, child_fact)? {
                    return Ok(false);
                }
            }
            RuntimeEvent::CompactionCompleted { .. } => {
                let Some(occupancy) = &fact.occupancy else {
                    return Ok(false);
                };
                self.head.occupancy.clone_from(&occupancy.value);
                self.head.projection_head = Some(occupancy.projection_head.clone());
            }
            _ => self.tool_event(fact),
        }
        self.recovery.push(
            event,
            assistant
                .and_then(|header| header.transcript_cursor)
                .map(Into::into),
        )?;
        self.attempt.push(event, assistant)
    }

    fn tool(
        &mut self,
        occurrence: &rustx_events::types::ToolObservationOccurrence,
    ) -> Option<&mut crate::observation::NativeToolObservationHeader> {
        let locator = rustx_observation::content::CanonicalContentLocator::ByLedgerPosition {
            position: occurrence.ledger_position,
        };
        self.tools
            .values_mut()
            .find(|page| page.locator == locator)?
            .headers
            .iter_mut()
            .find(|slot| slot.association.block_index == occurrence.block_index)
    }

    fn push(&mut self, header: TranscriptHeader, owned: bool) {
        if owned {
            self.owned.push(if let Some(entry) = &header.display {
                crate::response_completed::selection(entry)
            } else {
                crate::observation::ResponsePageSelection {
                    cursor: header.cursor.get(),
                    kind: crate::observation::ResponsePageSelectionKind::Deferred(
                        header
                            .message
                            .as_ref()
                            .and_then(|m| m.locator.as_ref())
                            .and_then(|locator| serde_json::to_value(locator).ok()),
                    ),
                }
            });
        }
        self.page.headers.push(header);
    }

    fn decorate(&mut self, cut: &ObservationReadCut) -> Result<bool, StoreError> {
        for selection in &self.owned {
            let Some(item) = self.attempt.item(cut, selection)? else {
                return Ok(false);
            };
            self.items.insert(selection.cursor, item);
        }
        Ok(true)
    }

    fn render(&mut self) -> Result<bool, StoreError> {
        let mut page = self.page.clone();
        for header in &mut page.headers {
            if let Some(tools) = self.tools.get_mut(&header.cursor.get()) {
                tools.cut = page.cut.clone();
                let Some(rendered) = super::observation_tools::bounded_page(tools) else {
                    return Ok(false);
                };
                super::observation::enrich_transcript_tools(header, &rendered)?;
            } else {
                for frontier in &mut header.collections {
                    if frontier
                        .domain
                        .rsplit_once('.')
                        .is_some_and(|(_, family)| family == "tools")
                    {
                        frontier.revision = page.cut.read.journal;
                    }
                }
            }
        }
        let mut transcript = crate::observation::transcript::transcript_header_view(page);
        let cut = &self.page.cut;
        let mut items = Vec::new();
        for selection in crate::response_completed::response_page_selections(&transcript) {
            items.push(
                self.items
                    .get(&selection.cursor)
                    .cloned()
                    .unwrap_or_default(),
            );
        }
        crate::response_completed::apply_page_facts(
            &mut transcript,
            cut.read.journal,
            ResponsePage {
                items,
                statistics: Some(self.statistics.statistics()),
            },
        )?;
        self.head.transcript_rows =
            observation_checkpoint::prepared_rows(&cut.read.conversation_id, &transcript);
        self.head.transcript = transcript;
        Ok(true)
    }
}

impl Commit {
    fn message(&self, position: u64) -> Option<&MessageHeader> {
        self.batches
            .iter()
            .flat_map(|b| &b.head)
            .find(|h| h.ledger_position == Some(position))
    }
}
