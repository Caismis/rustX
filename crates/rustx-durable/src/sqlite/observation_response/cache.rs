use super::{
    ObservationReadCut, ResponsePageItem, ResponsePageSelection, ResponsePageSelectionKind,
};
use crate::sqlite::mutations::{Columns, touches};
use crate::sqlite::schema::{SchemaVersions, Versions};
use crate::sqlite::{ConversationStoreError, storage};
use rusqlite::{TransactionState, hooks::PreUpdateCase};
use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

const CAPACITY: usize = 32;
const ITEM_BUDGET: usize = 16 * 1024;
use super::super::observation::TRANSCRIPT_ROW_PROOF_BYTES;

#[derive(Clone, Copy, Default)]
pub struct Dependencies {
    pub journal: u64,
    pub ledger: u64,
    pub transcript: u64,
}

struct Entry {
    selection: ResponsePageSelection,
    cut: ObservationReadCut,
    item: Arc<ResponsePageItem>,
}
pub struct Hit {
    pub item: Arc<ResponsePageItem>,
}
struct Row {
    header: super::super::observation::TranscriptRowProof,
    response: Option<Arc<ResponsePageItem>>,
    prepared: crate::observation::transcript::PreparedTranscriptRow,
}
#[derive(Default)]
struct State {
    versions: Option<Versions>,
    epoch: u64,
    entries: VecDeque<Entry>,
    rows: VecDeque<Row>,
}

pub struct Owner {
    epoch: AtomicU64,
    journal: AtomicU64,
    ledger: AtomicU64,
    transcript: AtomicU64,
    installed_schema: SchemaVersions,
    state: Mutex<State>,
}

impl Owner {
    pub(in crate::sqlite) fn new(installed_schema: SchemaVersions) -> Arc<Self> {
        Arc::new(Self {
            epoch: AtomicU64::new(0),
            journal: AtomicU64::new(0),
            ledger: AtomicU64::new(0),
            transcript: AtomicU64::new(0),
            installed_schema,
            state: Mutex::new(State::default()),
        })
    }
    pub fn invalidate(&self) {
        let _ = self
            .epoch
            .try_update(Ordering::AcqRel, Ordering::Acquire, |epoch| {
                Some(epoch.saturating_add(1))
            });
    }
    pub(in crate::sqlite) fn observe(
        &self,
        table: &str,
        change: &PreUpdateCase,
        columns: &Columns,
    ) {
        let invalidates = match table {
            "entries" => {
                touches(change, columns.wire, &self.journal)
                    || touches(change, columns.assistant_ledger, &self.ledger)
                    || touches(change, columns.ordinal, &self.ledger)
                    || touches(change, columns.id, &self.transcript)
            }
            "document_revisions" => touches(change, columns.position, &self.journal),
            _ => false,
        };
        if invalidates {
            self.invalidate();
        }
    }
    pub fn capture(
        &self,
        validated: &super::super::observation::ValidatedCut<'_, '_>,
    ) -> Result<Option<Snapshot>, ConversationStoreError> {
        let connection = validated.connection()?;
        let cut = validated.expected();
        if connection
            .transaction_state(Some("main"))
            .map_err(|error| storage(error.to_string()))?
            != TransactionState::Read
        {
            return Ok(None);
        }
        let versions = Versions::read(connection)?;
        let epoch = self.epoch.load(Ordering::Acquire);
        let mut state = self
            .state
            .lock()
            .map_err(|_| storage("response proof lock poisoned"))?;
        if state.versions != Some(versions) || state.epoch != epoch {
            state.entries.clear();
            state.versions = Some(versions);
            state.epoch = epoch;
            self.journal.store(0, Ordering::Relaxed);
            self.ledger.store(0, Ordering::Relaxed);
            self.transcript.store(0, Ordering::Relaxed);
        }
        drop(state);
        if epoch == u64::MAX || versions.schema != self.installed_schema {
            return Ok(None);
        }
        let actual = validated.actual();
        Ok(Some(Snapshot {
            epoch,
            admit: (
                actual.read.journal,
                actual.ledger_through,
                actual.read.transcript,
            ) == (cut.read.journal, cut.ledger_through, cut.read.transcript),
        }))
    }
    pub fn get(
        &self,
        snapshot: Snapshot,
        cut: &ObservationReadCut,
        selection: &ResponsePageSelection,
    ) -> Result<Option<Hit>, ConversationStoreError> {
        let state = self
            .state
            .lock()
            .map_err(|_| storage("response proof lock poisoned"))?;
        if state.epoch != snapshot.epoch {
            return Ok(None);
        }
        Ok(state
            .entries
            .iter()
            .find(|entry| {
                same_selection(&entry.selection, selection)
                    && entry.cut.read.conversation_id == cut.read.conversation_id
                    && entry.cut.read.journal <= cut.read.journal
                    && entry.cut.read.transcript <= cut.read.transcript
                    && entry.cut.ledger_through <= cut.ledger_through
                    && entry.cut.surface_revision <= cut.surface_revision
                    && entry.cut.inherited_through == cut.inherited_through
            })
            .map(|entry| Hit {
                item: entry.item.clone(),
            }))
    }
    pub fn insert(
        &self,
        snapshot: Snapshot,
        cut: &ObservationReadCut,
        selection: &ResponsePageSelection,
        item: &ResponsePageItem,
        dependencies: Dependencies,
    ) -> Result<Option<Arc<ResponsePageItem>>, ConversationStoreError> {
        if !snapshot.admit
            || cut.read.conversation_id.as_str().len() > 512
            || !bounded_selection(selection)
            || rustx_types::observation::preflight::bounded_fit(
                &(&item.process, &item.response, &item.identity_fields),
                ITEM_BUDGET,
            ) != Some(true)
        {
            return Ok(None);
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| storage("response proof lock poisoned"))?;
        if state.epoch != snapshot.epoch || self.epoch.load(Ordering::Acquire) != snapshot.epoch {
            return Ok(None);
        }
        state
            .entries
            .retain(|entry| !same_selection(&entry.selection, selection));
        if state.entries.len() == CAPACITY {
            state.entries.pop_front();
        }
        self.journal
            .fetch_max(dependencies.journal, Ordering::Relaxed);
        self.ledger
            .fetch_max(dependencies.ledger, Ordering::Relaxed);
        self.transcript
            .fetch_max(dependencies.transcript, Ordering::Relaxed);
        #[cfg(any(test, feature = "test-hooks"))]
        super::OWNERSHIP_WORK.with(|work| {
            let (owners, clones, moves) = work.get();
            work.set((owners + 1, clones + 1, moves));
        });
        let item = Arc::new(item.clone());
        state.entries.push_back(Entry {
            selection: selection.clone(),
            cut: cut.clone(),
            item: item.clone(),
        });
        Ok(Some(item))
    }
    /// Exact freshly read descriptor bytes reuse only the decoded message.
    /// Tool reads and response authorization still run independently afterward;
    /// epoch changes never authorize a prior complete decoration here.
    pub fn transcript_descriptor(
        &self,
        source: &super::super::observation::TranscriptDescriptorSource<'_>,
    ) -> Result<
        Option<(
            Arc<super::super::observation::TranscriptDescriptor>,
            crate::observation::transcript::PreparedTranscriptRow,
        )>,
        ConversationStoreError,
    > {
        let state = self
            .state
            .lock()
            .map_err(|_| storage("response proof lock poisoned"))?;
        Ok(state
            .rows
            .iter()
            .find(|row| row.header.matches_descriptor(source))
            .map(|row| (row.header.descriptor(), row.prepared.clone())))
    }
    /// Exact current descriptor and Tool bytes authorize body reuse only.
    /// Reusing the complete row additionally requires the authenticated response
    /// owner. Running/delegated reads keep current decoration and a fresh row.
    pub fn transcript_row(
        &self,
        conversation: &rustx_types::runtime::identity::ConversationId,
        value: &Arc<crate::observation::transcript::RuntimeClientTranscriptEntry>,
        header: Option<super::super::observation::TranscriptRowProof>,
        response: Option<&Arc<ResponsePageItem>>,
    ) -> Result<crate::observation::transcript::PreparedTranscriptRow, ConversationStoreError> {
        use crate::observation::transcript::PreparedTranscriptRow;
        let Some(header) = header else {
            #[cfg(any(test, feature = "test-hooks"))]
            super::record_row_work(false);
            return Ok(PreparedTranscriptRow::new(
                conversation.clone(),
                value.clone(),
            ));
        };
        let mut state = self
            .state
            .lock()
            .map_err(|_| storage("response proof lock poisoned"))?;
        let response = response.filter(|response| {
            state.epoch == self.epoch.load(Ordering::Acquire)
                && state
                    .entries
                    .iter()
                    .any(|entry| Arc::ptr_eq(&entry.item, response))
        });
        let prior = state.rows.iter().find(|row| row.header == header);
        if let Some(row) = prior
            && row
                .response
                .as_ref()
                .zip(response)
                .is_some_and(|(old, current)| Arc::ptr_eq(old, current))
        {
            #[cfg(any(test, feature = "test-hooks"))]
            super::record_row_work(true);
            return Ok(row.prepared.clone());
        }
        #[cfg(any(test, feature = "test-hooks"))]
        super::record_row_work(false);
        let prepared = prior.map_or_else(
            || PreparedTranscriptRow::new(conversation.clone(), value.clone()),
            |row| row.prepared.with_decoration(value),
        );
        let bytes = header.retained_bytes();
        if bytes > TRANSCRIPT_ROW_PROOF_BYTES {
            return Ok(prepared);
        }
        state
            .rows
            .retain(|row| row.header.cursor() != header.cursor());
        let mut retained = state
            .rows
            .iter()
            .map(|row| row.header.retained_bytes())
            .sum::<usize>();
        while state.rows.len() == CAPACITY || retained + bytes > TRANSCRIPT_ROW_PROOF_BYTES {
            let removed = state.rows.pop_front().expect("bounded row proof eviction");
            retained -= removed.header.retained_bytes();
        }
        state.rows.push_back(Row {
            header,
            response: response.cloned(),
            prepared: prepared.clone(),
        });
        Ok(prepared)
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn len(&self) -> usize {
        self.state.lock().unwrap().entries.len()
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn row_retention(&self) -> (usize, usize) {
        let state = self.state.lock().unwrap();
        (
            state.rows.len(),
            state
                .rows
                .iter()
                .map(|row| row.header.retained_bytes())
                .sum(),
        )
    }
}

#[derive(Clone, Copy)]
pub struct Snapshot {
    epoch: u64,
    admit: bool,
}

fn same_selection(a: &ResponsePageSelection, b: &ResponsePageSelection) -> bool {
    a.cursor == b.cursor
        && match (&a.kind, &b.kind) {
            (ResponsePageSelectionKind::Process, ResponsePageSelectionKind::Process) => true,
            (ResponsePageSelectionKind::Message(a), ResponsePageSelectionKind::Message(b)) => {
                a == b
            }
            (ResponsePageSelectionKind::Deferred(a), ResponsePageSelectionKind::Deferred(b)) => {
                a == b
            }
            _ => false,
        }
}
fn bounded_selection(selection: &ResponsePageSelection) -> bool {
    match &selection.kind {
        ResponsePageSelectionKind::Process => true,
        ResponsePageSelectionKind::Message(id) => id.as_str().len() <= 256,
        ResponsePageSelectionKind::Deferred(value) => {
            rustx_types::observation::preflight::bounded_fit(value, 512) == Some(true)
        }
    }
}
