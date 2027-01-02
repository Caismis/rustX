//! Bounded response decoration for a single validated read cut.
use super::observation_model_recovery::{Page, Recovery};
#[cfg(any(test, feature = "test-hooks"))]
use super::statements::FixedStatements;
use super::{Connection, OptionalExtension, StoreError, params, storage};
use crate::observation::turn::{CompletedResponseView, TurnProcessView};
use crate::observation::{
    AttemptExecutionSummary, AttemptMemberCounts, HEADER_PAGE_MAX, InheritedResponseHeader,
    ObservationReadCut, ResponseIdentityField, ResponseIdentitySource, ResponsePageItem,
    ResponsePageSelection, ResponsePageSelectionKind,
};
use crate::working_set::SurfaceRevision;
use rustx_identity::{ConversationId, MessageId};
use rustx_observation::content::CanonicalContentLocator;
use std::collections::BTreeMap;
#[cfg(any(test, feature = "test-hooks"))]
use {super::Transaction, crate::observation::ResponsePage};

type Models = (u64, u64, Option<u64>);

#[derive(Default)]
struct Owner {
    selected: Option<u64>,
    process: Option<TurnProcessView>,
    source: Option<ResponseIdentitySource>,
}

struct Reader<'a> {
    connection: &'a Connection,
    fork: super::forks::Page,
    conversation: &'a ConversationId,
    cut: &'a ObservationReadCut,
    attempts: BTreeMap<u64, MountedAttempt>,
    processes: BTreeMap<u64, Option<TurnProcessView>>,
    inherited: BTreeMap<u64, Option<InheritedResponseHeader>>,
    responses: BTreeMap<(bool, u64), Option<CompletedResponseView>>,
    fields: BTreeMap<(bool, u64), Vec<ResponseIdentityField>>,
}

#[cfg(any(test, feature = "test-hooks"))]
pub(super) fn retry_source(
    connection: &Connection,
    request: u64,
    through: u64,
) -> Result<(Option<CanonicalContentLocator>, Option<MessageId>), StoreError> {
    let (position, identity, available): (Option<u64>, Option<String>, bool) = connection
        .query_row_cached(
            "SELECT m.message_ordinal, m.header_json->>'$.identity', m.header_json IS NOT NULL
             FROM entries ent INDEXED BY entries_wire
             CROSS JOIN documents r INDEXED BY documents_request_position
               ON r.scope=ent.conversation_id AND r.position=ent.id
             LEFT JOIN conversation_entries m ON m.message_ordinal=(
                 SELECT p.prompt_ordinal FROM turn_prompts p
                 WHERE p.conversation_id=ent.conversation_id
                   AND p.attempt_key=(CASE WHEN ent.attempt_num IS NOT NULL THEN 'n:' || ent.attempt_num
                                           WHEN ent.attempt_id IS NOT NULL THEN 't:' || ent.attempt_id
                                           ELSE '' END)
                   AND p.wire_sequence<=ent.wire_sequence
                 ORDER BY p.wire_sequence LIMIT 1)
             WHERE ent.conversation_id=rustx_conversation_row() AND ent.wire_sequence=?1 AND ?1<=?2
               AND r.kind='request' AND r.seq=1",
            params![request, through], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|error| super::sqlite_error(&error, "retry message unavailable"))?
        .ok_or_else(|| StoreError::InvalidReference("retry source is outside this Agent request cut".into()))?;
    if position.is_some() && !available {
        return Err(storage("native retry message header unavailable"));
    }
    Ok((
        position.map(|position| CanonicalContentLocator::ByLedgerPosition { position }),
        identity.map(MessageId::new),
    ))
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn read(
    transaction: &Transaction<'_>,
    conversation: &ConversationId,
    cut: &ObservationReadCut,
    selections: &[ResponsePageSelection],
    include_statistics: bool,
) -> Result<ResponsePage, StoreError> {
    if selections.len() > HEADER_PAGE_MAX {
        return Err(StoreError::InvalidReference(
            "response page exceeds native header limit".into(),
        ));
    }
    let validated = super::observation::ValidatedCut::new(transaction, conversation, cut)?;
    read_validated(&validated, selections, include_statistics)
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn read_validated(
    validated: &super::observation::ValidatedCut<'_, '_>,
    selections: &[ResponsePageSelection],
    include_statistics: bool,
) -> Result<ResponsePage, StoreError> {
    Ok(ResponsePage {
        items: page_facts(
            validated.connection()?,
            validated.expected(),
            selections,
            |fork| {
                let entries = selected_entries(
                    validated.connection()?,
                    validated.expected(),
                    selections,
                    fork,
                )?;
                let states = members::page(
                    validated.connection()?,
                    &entries
                        .iter()
                        .flatten()
                        .filter_map(|e| e.attempt.as_deref())
                        .collect(),
                    validated.expected().read.journal,
                    None,
                    |_| Ok(()),
                )?;
                Ok((entries, states))
            },
        )?
        .0,
        statistics: include_statistics
            .then(|| super::observation_statistics::read_validated(validated))
            .transpose()?,
    })
}

pub(super) fn read_items(
    connection: &Connection,
    cut: &ObservationReadCut,
    selections: &[ResponsePageSelection],
    mut owners: PageOwners,
    statistics: Option<&mut super::observation_statistics::MountedStatistics>,
    recovery: &mut Recovery,
) -> Result<(Vec<ResponsePageItem>, Option<MountedAttempt>), StoreError> {
    page_facts(connection, cut, selections, |_| {
        let (states, loaded) = owners.load(connection, cut, statistics)?;
        *recovery = loaded;
        let entries = selections
            .iter()
            .map(|s| owners.entries.remove(&s.cursor))
            .collect();
        Ok((entries, states))
    })
}

fn page_facts(
    connection: &Connection,
    cut: &ObservationReadCut,
    selections: &[ResponsePageSelection],
    select: impl FnOnce(bool) -> Result<(Vec<Option<Entry>>, members::Attempts), StoreError>,
) -> Result<(Vec<ResponsePageItem>, Option<MountedAttempt>), StoreError> {
    let conversation = &cut.read.conversation_id;
    if selections.len() > HEADER_PAGE_MAX {
        return Err(StoreError::InvalidReference(
            "response page exceeds native header limit".into(),
        ));
    }
    if selections
        .iter()
        .any(|selection| selection.cursor > cut.read.transcript)
    {
        return Err(StoreError::InvalidReference(
            "response source beyond native transcript cut".into(),
        ));
    }
    let fork = selections
        .iter()
        .any(|s| s.cursor <= cut.inherited_through.get())
        && super::forks::is_fork(connection)?;
    let mut reader = Reader {
        fork: super::forks::Page::default(),
        connection,
        conversation,
        cut,
        attempts: BTreeMap::new(),
        processes: BTreeMap::new(),
        inherited: BTreeMap::new(),
        responses: BTreeMap::new(),
        fields: BTreeMap::new(),
    };
    let mut items = Vec::with_capacity(selections.len());
    let (mut entries, states) = select(fork)?;
    for entry in entries.iter_mut().flatten() {
        entry.sequence = entry
            .attempt
            .as_ref()
            .and_then(|id| states.get(id))
            .map(|(anchor, _)| *anchor)
            .filter(|v| *v > 0);
    }
    reader.attempts = states
        .into_values()
        .filter(|(anchor, _)| *anchor != 0)
        .collect();
    for (selection, entry) in selections.iter().zip(entries) {
        items.push(reader.read_item(selection, fork, entry)?);
    }
    Ok((items, reader.attempts.into_values().next_back()))
}

#[derive(Default)]
pub(super) struct PageOwners {
    entries: BTreeMap<u64, Entry>,
    pub recovery: Page,
}
impl PageOwners {
    fn load(
        &self,
        connection: &Connection,
        cut: &ObservationReadCut,
        statistics: Option<&mut super::observation_statistics::MountedStatistics>,
    ) -> Result<(members::Attempts, Recovery), StoreError> {
        self.recovery.load(
            connection,
            self.entries.values().filter_map(|e| e.attempt.as_deref()),
            cut,
            statistics,
        )
    }

    pub(super) fn message(
        &mut self,
        cursor: u64,
        header: &crate::observation::MessageHeader,
        attempt: Option<String>,
    ) {
        if matches!(header.role.as_str(), "assistant" | "tool") {
            self.entries.insert(
                cursor,
                Entry {
                    position: header.ledger_position,
                    role: Some(header.role.clone()),
                    selected: header.ledger_position,
                    attempt,
                    ..Entry::default()
                },
            );
        }
    }
    pub(super) fn terminal(&mut self, cursor: u64, attempt: Option<String>) {
        self.entries.insert(
            cursor,
            Entry {
                attempt,
                ..Entry::default()
            },
        );
    }
}

#[derive(Clone, Default)]
struct Entry {
    position: Option<u64>,
    role: Option<String>,
    selected: Option<u64>,
    ordinary_user: bool,
    attempt: Option<String>,
    sequence: Option<u64>,
}

#[cfg(any(test, feature = "test-hooks"))]
fn selected_entries(
    connection: &Connection,
    cut: &ObservationReadCut,
    selections: &[ResponsePageSelection],
    fork: bool,
) -> Result<Vec<Option<Entry>>, StoreError> {
    let mut entries = vec![None; selections.len()];
    let keys: Vec<_> = selections
        .iter()
        .enumerate()
        .filter(|(_, s)| !fork || s.cursor > cut.inherited_through.get())
        .map(|(index, s)| {
            (
                index,
                s.cursor,
                match &s.kind {
                    ResponsePageSelectionKind::Message(id) => Some(id.as_str()),
                    _ => None,
                },
            )
        })
        .collect();
    if keys.is_empty() {
        return Ok(entries);
    }
    let keys = super::encode(&keys, "response selections")?;
    let error = |e: rusqlite::Error| super::sqlite_error(&e, e.to_string());
    let mut statement = connection.prepare_cached(
        concat!("SELECT s.value->>0,
                CASE WHEN m.transcript_kind='message' THEN m.message_ordinal END,
                CASE WHEN m.header_journal<=?2 THEN m.header_json->>'$.role' END,
                CASE WHEN m.message_id=s.value->>2 THEN m.message_ordinal END,
                m.complete_input IS NOT NULL,
                CASE WHEN m.transcript_kind='attempt_terminal' AND m.wire_sequence<=?2
                          THEN CASE WHEN m.attempt_id IS NOT NULL THEN m.attempt_id WHEN m.attempt_num IS NOT NULL THEN coalesce(m.wire_conversation_id,rustx_conversation()) || '-attempt-' || m.attempt_num END
                     WHEN m.transcript_kind='message' AND m.header_journal<=?2 THEN
                     CASE WHEN m.kind_code=", journal_key!(assistant_message_committed), "
                          THEN CASE WHEN m.attempt_id IS NOT NULL THEN m.attempt_id WHEN m.attempt_num IS NOT NULL THEN coalesce(m.wire_conversation_id,rustx_conversation()) || '-attempt-' || m.attempt_num END
                          WHEN m.header_json->>'$.role'='tool' THEN
                           (SELECT CASE WHEN a.attempt_id IS NOT NULL THEN a.attempt_id WHEN a.attempt_num IS NOT NULL THEN coalesce(a.wire_conversation_id,rustx_conversation()) || '-attempt-' || a.attempt_num END
                            FROM entries a INDEXED BY entries_message_id
                            WHERE a.conversation_id=m.conversation_id AND a.message_id=json_extract(m.record,'$.message.occurrence.assistant_message_id'))
                          WHEN m.header_json->>'$.role'='assistant' THEN
                           (SELECT CASE WHEN a.attempt_id IS NOT NULL THEN a.attempt_id WHEN a.attempt_num IS NOT NULL THEN coalesce(a.wire_conversation_id,rustx_conversation()) || '-attempt-' || a.attempt_num END
                            FROM event_refs er CROSS JOIN entries a INDEXED BY entries_wire
                              ON a.conversation_id=er.conversation_id AND a.wire_sequence=er.wire_sequence
                            WHERE er.conversation_id=m.conversation_id AND er.scope_kind=2 AND er.ref_key=m.message_id
                              AND er.kind_code=", journal_key!(assistant_message_committed), " AND er.wire_sequence<=?2
                            ORDER BY er.wire_sequence DESC LIMIT 1) END END
         FROM json_each(?1) s CROSS JOIN conversation_entries m
         WHERE m.position=s.value->>1 AND
               ((m.transcript_kind='message' AND m.message_ordinal<=?3)
                OR m.transcript_kind IN ('attempt_terminal','inherited_turn'))")
    ).map_err(error)?;
    let rows = statement
        .query_map(params![keys, cut.read.journal, cut.ledger_through], |row| {
            Ok((
                row.get::<_, usize>(0)?,
                Entry {
                    position: row.get(1)?,
                    role: row.get(2)?,
                    selected: row.get(3)?,
                    ordinary_user: row.get(4)?,
                    attempt: row.get(5)?,
                    sequence: None,
                },
            ))
        })
        .map_err(error)?;
    for row in rows {
        let (index, entry) = row.map_err(error)?;
        entries[index] = Some(entry);
    }
    Ok(entries)
}

fn source_key(source: &ResponseIdentitySource) -> (bool, u64) {
    match source {
        ResponseIdentitySource::Attempt { sequence } => (false, *sequence),
        ResponseIdentitySource::Inherited { ordinal } => (true, *ordinal),
    }
}

pub(super) fn source_at_position(
    connection: &Connection,
    through: u64,
    position: u64,
) -> Result<Option<ResponseIdentitySource>, StoreError> {
    let sequence = super::observation_members::latest_for_ledger(connection, position, through)?;
    response_source(connection, position, sequence)
}

fn response_source(
    connection: &Connection,
    position: u64,
    sequence: Option<u64>,
) -> Result<Option<ResponseIdentitySource>, StoreError> {
    if let Some(sequence) = sequence {
        return Ok(Some(ResponseIdentitySource::Attempt { sequence }));
    }
    let ordinal: Option<u64> = connection.prepare_cached("SELECT provenance_ordinal FROM documents WHERE kind='response_provenance' AND scope=rustx_conversation_row() AND closing_ledger_position=?1").and_then(|mut statement| statement.query_row([position], |row| row.get(0))).optional().map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
    Ok(ordinal.map(|ordinal| ResponseIdentitySource::Inherited { ordinal }))
}

fn native_response(
    conversation: &ConversationId,
    summary: &AttemptExecutionSummary,
    counts: &AttemptMemberCounts,
    retry: impl FnOnce(
        Option<u64>,
    ) -> Result<(Option<CanonicalContentLocator>, Option<MessageId>), StoreError>,
) -> Result<Option<CompletedResponseView>, StoreError> {
    let owner = counts
        .process
        .clone()
        .ok_or_else(|| storage("native response owner unavailable"))?;
    if summary.terminal_kind.as_deref() != Some("attempt_completed")
        || !matches!(
            summary.finish_reason,
            Some(
                rustx_transcript::model::finish::ModelFinishReason::Stop
                    | rustx_transcript::model::finish::ModelFinishReason::Refusal
            )
        )
    {
        return Ok(None);
    }
    let Some(position) = summary.closing_ledger_position else {
        return Ok(None);
    };
    let revision = SurfaceRevision::new(position);
    let summary = summary.clone();
    let Some(ended) = summary.ended_at else {
        return Ok(None);
    };
    let (retry_locator, retry_id) = retry(summary.last_request_sequence)?;
    Ok(Some(crate::response_completed::completed_response_view(
        conversation,
        summary,
        owner,
        revision,
        retry_locator,
        retry_id,
        ended,
    )))
}

impl Reader<'_> {
    fn attempt(&self, sequence: u64) -> Result<&MountedAttempt, StoreError> {
        self.attempts
            .get(&sequence)
            .ok_or_else(|| storage("native response owner unavailable"))
    }

    fn inherited(&mut self, ordinal: u64) -> Result<Option<InheritedResponseHeader>, StoreError> {
        if let Some(header) = self.inherited.get(&ordinal) {
            return Ok(header.clone());
        }
        if super::forks::is_fork(self.connection)? {
            let header =
                super::forks::response_header(self.connection, ordinal, self.cut.ledger_through)?;
            self.inherited.insert(ordinal, header.clone());
            return Ok(header);
        }
        let bytes: Option<Vec<u8>> = self.connection.prepare_cached("SELECT display_provenance FROM documents WHERE kind='response_provenance' AND scope=rustx_conversation_row() AND provenance_ordinal=?1 AND closing_ledger_position<=?2").and_then(|mut statement| statement.query_row(params![ordinal, self.cut.ledger_through], |row| row.get(0))).optional().map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
        let header: Option<InheritedResponseHeader> = bytes
            .map(|bytes| serde_json::from_slice(&bytes).map_err(|error| storage(error.to_string())))
            .transpose()?;
        self.inherited.insert(ordinal, header.clone());
        Ok(header)
    }

    fn owner(
        &mut self,
        selection: &ResponsePageSelection,
        entry: Option<Entry>,
    ) -> Result<Owner, StoreError> {
        let cursor = selection.cursor;
        let Some(Entry {
            position,
            role,
            selected,
            ordinary_user,
            sequence,
            ..
        }) = entry
        else {
            return Ok(Owner::default());
        };
        let Some(position) = position else {
            let process =
                super::observation_members::transcript_process(self.connection, self.cut, cursor)?;
            return Ok(Owner {
                selected: None,
                process,
                source: sequence.map(|sequence| ResponseIdentitySource::Attempt { sequence }),
            });
        };
        let role = role.ok_or_else(|| storage("native member message header unavailable"))?;
        let source = match role.as_str() {
            "assistant" => response_source(self.connection, position, sequence)?,
            "tool" if sequence.is_some() => {
                sequence.map(|sequence| ResponseIdentitySource::Attempt { sequence })
            }
            "tool" => {
                let assistant =
                    super::canonical::tools::result_assistant_position(self.connection, position)?
                        .ok_or_else(|| storage("native Tool member owner unavailable"))?;
                source_at_position(self.connection, self.cut.read.journal, assistant)?
            }
            // A changed display header may hide the process without changing
            // the completed response belonging to the selected assistant.
            _ if matches!(selection.kind, ResponsePageSelectionKind::Message(_))
                && !ordinary_user =>
            {
                return Ok(Owner {
                    selected,
                    source: source_at_position(self.connection, self.cut.read.journal, position)?,
                    process: None,
                });
            }
            _ => return Ok(Owner::default()),
        };
        if cursor <= self.cut.inherited_through.get() {
            return Ok(Owner {
                selected,
                process: super::observation_members::transcript_process(
                    self.connection,
                    self.cut,
                    cursor,
                )?,
                source,
            });
        }
        let Some(ResponseIdentitySource::Attempt { sequence }) = source.as_ref() else {
            return Ok(Owner {
                selected,
                process: None,
                source,
            });
        };
        let process = if let Some(process) = self.processes.get(sequence) {
            process.clone()
        } else {
            let attempt = self.attempt(*sequence)?;
            let process = members::process_view_with_failure(
                self.cut.read.transcript,
                attempt.counts.clone(),
                None,
                |_| Ok(attempt.execution.summary.failure.clone()),
            )?;
            self.processes.insert(*sequence, process.clone());
            process
        };
        Ok(Owner {
            selected,
            process,
            source,
        })
    }

    fn append_revision(&self, position: u64) -> Result<SurfaceRevision, StoreError> {
        let position = crate::sqlite::content::canonical_position(
            self.connection,
            &CanonicalContentLocator::ByLedgerPosition { position },
        )?;
        Ok(SurfaceRevision::new(position))
    }

    fn response(
        &mut self,
        source: &ResponseIdentitySource,
    ) -> Result<Option<CompletedResponseView>, StoreError> {
        let key = source_key(source);
        if let Some(response) = self.responses.get(&key).cloned() {
            return Ok(response);
        }
        let response = self.read_response(source)?;
        self.responses.insert(key, response.clone());
        Ok(response)
    }

    fn read_response(
        &mut self,
        source: &ResponseIdentitySource,
    ) -> Result<Option<CompletedResponseView>, StoreError> {
        match *source {
            ResponseIdentitySource::Inherited { ordinal } => {
                let Some(header) = self.inherited(ordinal)? else {
                    return Ok(None);
                };
                let revision = self.append_revision(header.response.closing_ledger_position)?;
                Ok(Some(crate::response_completed::inherited_response_view_at(
                    header.response,
                    revision,
                )))
            }
            ResponseIdentitySource::Attempt { sequence } => {
                let attempt = self.attempt(sequence)?;
                native_response(
                    self.conversation,
                    &attempt.execution.summary,
                    &attempt.counts,
                    |_| Ok(attempt.retry_locator()),
                )
            }
        }
    }

    fn models(&mut self, source: &ResponseIdentitySource) -> Result<Models, StoreError> {
        match *source {
            ResponseIdentitySource::Attempt { sequence } => {
                let summary = &self.attempt(sequence)?.execution.summary;
                Ok((
                    summary.models_total,
                    summary.models.len() as u64,
                    execution::model_offset(summary),
                ))
            }
            ResponseIdentitySource::Inherited { ordinal } => {
                let header = self
                    .inherited(ordinal)?
                    .ok_or_else(|| storage("native response header unavailable"))?;
                Ok((
                    header.models_total,
                    header.response.models.len() as u64,
                    header.models_next_offset,
                ))
            }
        }
    }

    fn identity_fields(&mut self, source: &ResponseIdentitySource) -> Vec<ResponseIdentityField> {
        let key = source_key(source);
        if let Some(fields) = self.fields.get(&key) {
            return fields.clone();
        }
        let fields =
            super::observation::response_identity_fields(self.connection, self.cut, source);
        self.fields.insert(key, fields.clone());
        fields
    }

    fn matches_response(
        &self,
        selection: &ResponsePageSelection,
        value: &CompletedResponseView,
        selected: Option<u64>,
    ) -> Result<bool, StoreError> {
        Ok(match &selection.kind {
            ResponsePageSelectionKind::Process => false,
            ResponsePageSelectionKind::Message(id) => {
                let position: u64 = if let Some(position) = selected {
                    position
                } else {
                    self.connection
                        .prepare_cached(
                            "SELECT message_ordinal FROM ledger_entries WHERE message_id=?1",
                        )
                        .and_then(|mut statement| {
                            statement.query_row([id.as_str()], |row| row.get(0))
                        })
                        .map_err(|error| {
                            crate::sqlite::sqlite_error(
                                &error,
                                "native response locator unavailable",
                            )
                        })?
                };
                value.closing_locator == CanonicalContentLocator::ByLedgerPosition { position }
            }
            ResponsePageSelectionKind::Deferred(locator) => {
                locator.as_ref() == serde_json::to_value(&value.closing_locator).ok().as_ref()
            }
        })
    }

    fn read_item(
        &mut self,
        selection: &ResponsePageSelection,
        fork: bool,
        entry: Option<Entry>,
    ) -> Result<ResponsePageItem, StoreError> {
        let cursor = selection.cursor;
        let (owner, inherited) = if cursor <= self.cut.inherited_through.get() && fork {
            let (process, response) = self.fork.read(self.connection, self.cut, cursor)?;
            (
                Owner {
                    process,
                    ..Owner::default()
                },
                response,
            )
        } else {
            (self.owner(selection, entry)?, None)
        };
        let Owner {
            selected,
            process,
            source,
        } = owner;
        let deferred = matches!(&selection.kind, ResponsePageSelectionKind::Deferred(_));
        let mut failure_deferred = false;
        if !deferred && let Some(ResponseIdentitySource::Attempt { sequence }) = source.as_ref() {
            let summary = &self.attempt(*sequence)?.execution.summary;
            failure_deferred = summary.failure_deferred;
            if failure_deferred && summary.failure_readable_end == 0 {
                return Err(storage("native failure layout unavailable"));
            }
        }
        let mut inherited_models = None;
        let mut response = if matches!(&selection.kind, ResponsePageSelectionKind::Process) {
            None
        } else if let Some(value) = &inherited {
            let (summary, total, next) =
                super::provenance::response_summary(self.connection, value, || {
                    match super::forks::response_at(self.connection, cursor)? {
                        Some(ResponseIdentitySource::Inherited { ordinal }) => Ok(ordinal),
                        _ => Err(storage("missing inherited response ordinal")),
                    }
                })?;
            let revision = self.append_revision(summary.closing_ledger_position)?;
            inherited_models = Some((total, summary.models.len() as u64, next));
            Some(crate::response_completed::inherited_response_view_at(
                summary, revision,
            ))
        } else {
            source
                .as_ref()
                .map(|source| self.response(source))
                .transpose()?
                .flatten()
        };
        if let Some(value) = &response
            && !self.matches_response(selection, value, selected)?
        {
            response = None;
        }
        let visible = response.is_some() || (deferred && process.is_some());
        let models = if visible {
            source
                .as_ref()
                .map(|source| self.models(source))
                .transpose()?
                .or(inherited_models)
        } else {
            None
        };
        let needs_fields = visible
            && (deferred
                || response
                    .as_ref()
                    .is_some_and(|value| !value.deferred_fields.is_empty()));
        let identity_fields = if needs_fields && let Some(value) = &inherited {
            super::observation::identity_fields_from_lengths(|field| {
                match field {
                    0 => Some(&value.closing_message_id),
                    1 => value.retry_message_id.as_ref(),
                    _ => Some(&value.origin.closing_message_id),
                }
                .map(|id| id.as_str().len() as u64)
            })
        } else if needs_fields {
            source
                .as_ref()
                .map_or_else(Vec::new, |source| self.identity_fields(source))
        } else {
            Vec::new()
        };
        Ok(ResponsePageItem {
            process,
            response,
            failure_deferred,
            models,
            identity_fields,
        })
    }
}

use super::{observation_execution as execution, observation_members as members};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};

/// One active attempt. The window owns the mapping from transcript rows to attempts.
#[derive(Default)]
pub(super) struct MountedAttempt {
    pub(super) start: Option<members::Start>,
    pub(super) execution: execution::ExecutionLayout,
    pub(super) counts: AttemptMemberCounts,
    pub(super) retry: Option<(u64, Option<MessageId>)>,
}

impl MountedAttempt {
    fn retry_locator(&self) -> (Option<CanonicalContentLocator>, Option<MessageId>) {
        if self.execution.summary.last_request_sequence.is_some()
            && let Some((position, id)) = &self.retry
        {
            return (
                Some(CanonicalContentLocator::ByLedgerPosition {
                    position: *position,
                }),
                id.clone(),
            );
        }
        (None, None)
    }

    pub(super) fn ended(&self) -> bool {
        self.execution.summary.ended_at.is_some()
    }

    pub(super) fn push(
        &mut self,
        event: &RuntimeEventEnvelope,
        assistant: Option<&crate::observation::MessageHeader>,
    ) -> Result<bool, StoreError> {
        if !execution::required(event) {
            return Ok(true);
        }
        if matches!(event.event, RuntimeEvent::AttemptStarted { .. }) {
            self.start = Some((event.sequence, event.timestamp));
        }
        if self.start.is_none() {
            return Ok(false);
        }
        let header =
            if let RuntimeEvent::AssistantMessageCommitted { message_id, .. } = &event.event {
                // A deferred assistant identity requires a canonical metadata descriptor.
                let Some(h) = assistant
                    .filter(|h| h.role == "assistant" && h.identity.as_ref() == Some(message_id))
                else {
                    return Ok(false);
                };
                let Some(position) = h.ledger_position else {
                    return Ok(false);
                };
                Some((
                    position,
                    h.tool_call_count,
                    h.transcript_cursor.map(super::TranscriptCursor::get),
                ))
            } else {
                None
            };
        execution::fold(event, &mut self.execution)?;
        if members::owner(event).is_some() {
            members::fold_member(&mut self.counts, event, self.start, header, |_| {
                Err(storage("missing mounted identity"))
            })?;
        }
        self.finish_if_ended();
        Ok(true)
    }

    pub(super) fn finish_if_ended(&mut self) {
        if self.ended() {
            self.execution.summary =
                execution::finish_response(std::mem::take(&mut self.execution), &self.counts);
        }
    }

    pub(super) fn item(
        &self,
        cut: &ObservationReadCut,
        selection: &ResponsePageSelection,
    ) -> Result<Option<ResponsePageItem>, StoreError> {
        if self.counts.process.is_none() {
            return Ok(None);
        }
        let summary = &self.execution.summary;
        let process = members::process_view_with_failure(
            cut.read.transcript,
            self.counts.clone(),
            Some(super::TranscriptCursor::new(selection.cursor)),
            |_| Ok(summary.failure.clone()),
        )?;
        let deferred = matches!(selection.kind, ResponsePageSelectionKind::Deferred(_));
        let selected = match &selection.kind {
            ResponsePageSelectionKind::Process => false,
            ResponsePageSelectionKind::Message(id) => {
                self.counts.final_message_id.as_ref() == Some(id)
            }
            ResponsePageSelectionKind::Deferred(locator) => self
                .counts
                .final_message_locator
                .as_ref()
                .is_some_and(|v| locator.as_ref() == serde_json::to_value(v).ok().as_ref()),
        };
        let retry = self
            .retry
            .as_ref()
            .filter(|_| summary.last_request_sequence.is_some());
        let response = if selected {
            native_response(&cut.read.conversation_id, summary, &self.counts, |_| {
                Ok(self.retry_locator())
            })?
        } else {
            None
        };
        let visible = response.is_some() || (deferred && process.is_some());
        if visible && matches!(retry, Some((_, None))) {
            return Ok(None);
        }
        let identity_fields = if deferred && visible {
            super::observation::identity_fields_from_lengths(|field| {
                if field == 1 {
                    retry.as_ref().and_then(|(_, id)| id.as_ref())
                } else {
                    self.counts.final_message_id.as_ref()
                }
                .map(|id| id.as_str().len() as u64)
            })
        } else {
            vec![]
        };
        Ok(Some(ResponsePageItem {
            process,
            response,
            failure_deferred: !deferred && summary.failure_deferred,
            models: visible.then_some((
                summary.models_total,
                summary.models.len() as u64,
                execution::model_offset(summary),
            )),
            identity_fields,
        }))
    }
}

#[cfg(test)]
#[test]
fn mounted_attempt_matches_native_tool_rounds() {
    use crate::sqlite::{journal, test_support::*};
    let store = store();
    store.initialize(&[]).unwrap();
    append_completed_turns(&store, 1, 1, true);
    let cut = store.observation_read_cut().unwrap();
    let mut mounted = MountedAttempt::default();
    let mut rows = vec![];
    for sequence in 1..=cut.read.journal {
        let event = journal::find_event_at_sequence(&store.lock().unwrap(), sequence)
            .unwrap()
            .unwrap();
        let header = match &event.event {
            RuntimeEvent::AssistantMessageCommitted { message_id, .. }
            | RuntimeEvent::ToolMessageCommitted { message_id, .. } => {
                let h = store.message_header(message_id).unwrap().unwrap();
                let cursor = h.transcript_cursor.unwrap().get();
                rows.push(ResponsePageSelection {
                    cursor,
                    kind: ResponsePageSelectionKind::Message(message_id.clone()),
                });
                rows.push(ResponsePageSelection {
                    cursor,
                    kind: ResponsePageSelectionKind::Deferred(Some(
                        serde_json::to_value(&h.locator).unwrap(),
                    )),
                });
                Some(h)
            }
            _ => None,
        };
        assert!(mounted.push(&event, header.as_ref()).unwrap());
    }
    assert_eq!(rows.len(), 6);
    let request = mounted.execution.summary.last_request_sequence.unwrap();
    let (locator, id) = retry_source(&store.lock().unwrap(), request, cut.read.journal).unwrap();
    let retry = locator.map(|v| match v {
        CanonicalContentLocator::ByLedgerPosition { position } => (position, id),
        _ => panic!(),
    });
    let expected = store.observation_response_page(&cut, &rows, false).unwrap();
    mounted.retry = retry;
    for (selection, item) in rows.iter().zip(expected.items) {
        let actual = mounted.item(&cut, selection).unwrap().unwrap();
        assert_eq!(actual.process, item.process);
        assert_eq!(actual.response, item.response);
        assert_eq!(actual.models, item.models);
        assert_eq!(
            serde_json::to_value(actual.identity_fields).unwrap(),
            serde_json::to_value(item.identity_fields).unwrap()
        );
        assert_eq!(actual.failure_deferred, item.failure_deferred);
    }
}
