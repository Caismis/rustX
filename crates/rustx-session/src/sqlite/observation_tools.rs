//! Exact C occurrence plus bounded Tool execution evidence from its native J.
use super::observation::ToolAssociations;
use super::{Connection, ConversationId, OptionalExtension, StoreError, params, storage};
use crate::observation::{
    NativeToolObservationHeader, NativeToolObservationPage, ObservationReadCut,
};
use crate::sqlite::statements::FixedStatements as _;
use rustx_observation::content::{CanonicalContentLocator, ContentRepresentation, ContentSource};
use rustx_transcript::message::types::ContentBlockIndex;

pub(super) mod code_mode;

use rustx_transcript::tools::types::CODE_MODE_TOOL_ID as CODE_MODE_TOOL;

pub fn programmatic_page(
    connection: &Connection,
    conversation: &ConversationId,
    cut: &ObservationReadCut,
    locator: &CanonicalContentLocator,
    block: ContentBlockIndex,
    window: std::ops::Range<usize>,
) -> Result<crate::observation::code_mode::CodeModeObservation, StoreError> {
    let ToolAssociations { page, source, .. } = super::observation::tools_by_locator(
        connection,
        conversation,
        cut,
        locator,
        u64::from(block.get()),
        1,
    )?;
    let CanonicalContentLocator::ByLedgerPosition { position } = page.locator else {
        return Err(storage("Code Mode parent lacks canonical position"));
    };
    if page
        .headers
        .first()
        .is_none_or(|header| header.block_index != block)
    {
        return Err(storage("Code Mode parent occurrence unavailable"));
    }
    let owner = source.assistant()?;
    let (_, call) = super::canonical::tools::call_at(owner, block)?;
    if call.tool_id.as_str() != CODE_MODE_TOOL {
        return Err(storage("Tool occurrence is not a Code Mode parent"));
    }
    code_mode::children(
        connection,
        &owner.id,
        block,
        position,
        cut.read.journal,
        window.start,
        window.len(),
    )
    .map(|(view, _)| view)
}

pub const TOOL_WITNESS_SQL: &str = concat!(
    "SELECT ",
    super::observation_event::witness_columns!(),
    " FROM tool_events te CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=te.conversation_id AND e.wire_sequence=te.wire_sequence WHERE te.conversation_id=rustx_conversation_row() AND te.ledger=?1 AND te.block_index=?2 AND te.phase=?3 AND (?3!=1 OR e.kind_code=13) AND te.wire_sequence<=?4 ORDER BY te.wire_sequence DESC LIMIT 1"
);
pub const TOOL_RESULT_SQL: &str = "SELECT m.header_json, m.tool_result_json,
       CASE WHEN m.header_json->>'$.inline_bytes' IS NOT NULL THEN m.resolved_message_json END
     FROM tool_results tr
     CROSS JOIN main.canonical_messages m ON m.position=tr.entry_id
     WHERE tr.conversation_id=rustx_conversation_row()
       AND tr.assistant_message_id=?1 AND tr.block_index=?2
       AND m.message_role=3 AND m.message_ordinal<=?3 AND m.position<=?4
       AND m.header_journal<=?5 AND m.header_json IS NOT NULL";
pub const TOOL_RESULT_FORK_SQL: &str = "SELECT m.header_json, m.tool_result_json,
       CASE WHEN m.header_json->>'$.inline_bytes' IS NOT NULL THEN m.resolved_message_json END
     FROM (
       SELECT tr.entry_id FROM tool_results tr
       WHERE tr.conversation_id=rustx_conversation_row() AND tr.assistant_message_id=?1 AND tr.block_index=?2
       UNION ALL
       SELECT tr.entry_id FROM fork_chain c
       CROSS JOIN tool_results tr ON tr.conversation_id=c.id AND tr.assistant_message_id=?1 AND tr.block_index=?2
       WHERE tr.entry_id<=c.through
     ) r
     CROSS JOIN canonical_messages m ON m.position=r.entry_id
     WHERE m.message_role=3 AND m.message_ordinal<=?3 AND m.position<=?4
       AND (m.header_journal<=?5 OR m.conversation_id<>rustx_conversation_row()) AND m.header_json IS NOT NULL";

pub fn page(
    connection: &Connection,
    conversation: &ConversationId,
    cut: &ObservationReadCut,
    locator: &CanonicalContentLocator,
    offset: u64,
    limit: usize,
) -> Result<NativeToolObservationPage, StoreError> {
    let page = super::observation::tools_by_locator(
        connection,
        conversation,
        cut,
        locator,
        offset,
        limit,
    )?;
    #[cfg(any(test, feature = "test-hooks"))]
    AFTER_ASSOCIATIONS.with(|probe| {
        if let Some(probe) = probe.borrow_mut().take() {
            probe();
        }
    });
    page_at(connection, conversation, cut, page, None)
}

pub(super) const HEADER_BUDGET: usize = 786_432 - 1024;

fn encode_header(header: &mut NativeToolObservationHeader, remaining: usize) -> Option<Vec<u8>> {
    loop {
        if let Some(bytes) = rustx_observation::bounded::bounded_bytes(header, remaining) {
            return Some(bytes);
        }
        let view = header
            .code_mode
            .as_mut()
            .filter(|view| !view.children.is_empty())?;
        view.children.truncate(view.children.len() / 2);
    }
}

// Keep the full first child page for later facts even when this cut omits some previews.
pub(super) fn bounded_page(
    page: &NativeToolObservationPage,
) -> Option<std::borrow::Cow<'_, NativeToolObservationPage>> {
    let mut rendered = std::borrow::Cow::Borrowed(page);
    if page.headers.iter().any(|header| header.code_mode.is_some()) {
        let mut remaining = HEADER_BUDGET;
        for (index, header) in page.headers.iter().enumerate() {
            let bytes = rustx_observation::bounded::bounded_bytes(header, remaining)
                .or_else(|| encode_header(&mut rendered.to_mut().headers[index], remaining))?;
            remaining -= bytes.len();
        }
    }
    Some(rendered)
}

pub(super) fn page_at(
    connection: &Connection,
    conversation: &ConversationId,
    cut: &ObservationReadCut,
    ToolAssociations {
        page,
        source,
        results,
    }: ToolAssociations<'_>,
    mut starts: Option<(u64, &mut code_mode::WindowStarts)>,
) -> Result<NativeToolObservationPage, StoreError> {
    let owner = source.assistant()?;
    let raw = source.arguments();
    let CanonicalContentLocator::ByLedgerPosition { position: ledger } = &page.locator else {
        return Err(storage("native Tool page lacks resolved ledger position"));
    };
    let ledger = *ledger;
    let mut remaining = HEADER_BUDGET;
    let mut next_offset = page.next_offset;
    let mut headers = Vec::new();
    for (mut association, result) in page.headers.into_iter().zip(results) {
        let block = association.block_index.get();
        let (_, call) = super::canonical::tools::call_at(owner, association.block_index)?;
        let name = name_preview(&call.name).to_owned();
        let code_mode = (call.tool_id.as_str() == CODE_MODE_TOOL)
            .then(|| {
                if source.is_proposal() {
                    return Ok(crate::observation::code_mode::CodeModeObservation {
                        total: 0,
                        children: Vec::new(),
                        control_failure: None,
                    });
                }
                let (mut view, running) = code_mode::children(
                    connection,
                    &owner.id,
                    association.block_index,
                    ledger,
                    cut.read.journal,
                    0,
                    crate::observation::code_mode::PAGE_SIZE,
                )?;
                if !running.is_empty()
                    && let Some((cursor, starts)) = &mut starts
                {
                    starts.insert((*cursor, block), running);
                }
                code_mode::summarize(&mut view);
                Ok::<_, StoreError>(view)
            })
            .transpose()?;
        let argument_ref = bind_arguments(&mut association.call, ledger);
        let (started, terminal) = if source.is_proposal() {
            (None, None)
        } else {
            (
                witness(connection, cut, ledger, block, 1)?,
                witness(connection, cut, ledger, block, 2)?,
            )
        };
        let mut header = NativeToolObservationHeader {
            code_mode,
            name,
            arguments_json: arguments(
                connection,
                conversation,
                argument_ref.as_ref(),
                ledger,
                raw,
                call,
            )?,

            committed_result: result.transpose()?,
            started,
            terminal,
            association,
        };
        #[cfg(any(test, feature = "test-hooks"))]
        PAGE_WORK.with(|work| work.set(work.get() + 1));
        let Some(bytes) = encode_header(&mut header, remaining) else {
            next_offset = Some(u64::from(block));
            break;
        };
        remaining -= bytes.len();
        headers.push(header);
    }
    if headers.is_empty() && next_offset.is_some() {
        return Err(storage("native Tool observation page cannot advance"));
    }
    Ok(NativeToolObservationPage {
        cut: page.cut,
        message_id: page.message_id,
        locator: page.locator,
        total: page.total,
        offset: page.offset,
        headers,
        next_offset,
    })
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static PAGE_WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static AFTER_ASSOCIATIONS: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}
#[cfg(any(test, feature = "test-hooks"))]
pub fn probe_after_associations(probe: impl FnOnce() + 'static) {
    AFTER_ASSOCIATIONS.with(|slot| *slot.borrow_mut() = Some(Box::new(probe)));
}
/// Mandatory native Tool header encodes, shared by public and proven reads.
#[cfg(any(test, feature = "test-hooks"))]
pub fn page_work() -> usize {
    PAGE_WORK.with(|work| work.replace(0))
}
fn witness(
    connection: &Connection,
    cut: &ObservationReadCut,
    ledger: u64,
    block: u32,
    phase: u8,
) -> Result<Option<crate::observation::ObservationEventWitness>, StoreError> {
    let row = connection
        .query_row_cached(
            TOOL_WITNESS_SQL,
            params![ledger, block, phase, cut.read.journal],
            super::observation_event::WitnessRow::read,
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    row.map(|row| {
        row.materialize(connection)?
            .ok_or_else(|| storage("native Tool execution witness unavailable"))
    })
    .transpose()
}

#[must_use]
pub fn result_header(
    result: &rustx_transcript::tools::types::ToolExecutionResult,
) -> crate::observation::NativeToolResultHeader {
    let mut complete = crate::observation::bounded::bounded_clone(result, 14_336);
    let defer_effects = !crate::observation::tool::inline_todo_effects(result);
    if defer_effects && let Some(summary) = &mut complete {
        summary.todo_effects.clear();
    }
    crate::observation::NativeToolResultHeader {
        content_total: result.content.len() as u64,
        result_deferred: complete.is_none() || defer_effects,
        result: complete.unwrap_or_else(|| rustx_transcript::tools::types::ToolExecutionResult {
            workflow: None,
            status: super::observation_receipt::positive_status(&result.status),
            content: Vec::new(),
            duration_ms: result.duration_ms,
            exit_code: result.exit_code,
            artifacts: Vec::new(),
            todo_effects: Vec::new(),
            deliveries: Vec::new(),
            truncation: result.truncation.clone(),
            managed_output: None,
        }),
    }
}
pub(super) fn committed_result(
    bytes: Option<Vec<u8>>,
    inline: Option<Box<crate::observation::NativeToolResultHeader>>,
) -> Result<crate::observation::NativeToolResultHeader, StoreError> {
    if let Some(bytes) = bytes {
        if bytes.len() > 16_384 {
            return Err(storage("oversized native Tool result summary"));
        }
        return serde_json::from_slice(&bytes).map_err(|error| storage(error.to_string()));
    }
    inline
        .map(|header| *header)
        .ok_or_else(|| storage("native Tool result summary unavailable"))
}

#[must_use]
pub fn name_preview(name: &str) -> &str {
    let mut end = name.len().min(256);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

fn bind_arguments(
    call: &mut crate::observation::MessageBlockHeader,
    ledger: u64,
) -> Option<rustx_observation::content::ContentRef> {
    let argument_ref = argument_reference(call, ledger);
    if let Some(reference) = &argument_ref
        && !call
            .content
            .iter()
            .any(|binding| binding.content_ref.as_ref() == reference)
    {
        call.content.push(crate::observation::cut::ContentBinding {
            source_path: None,
            path: vec!["value".into(), "arguments".into()],
            content_ref: reference.clone().into(),
            deferred: reference.readable_end > 1024,
        });
    }
    argument_ref
}

fn argument_reference(
    call: &crate::observation::MessageBlockHeader,
    ledger: u64,
) -> Option<rustx_observation::content::ContentRef> {
    use rustx_observation::content::{
        CanonicalContentComponent::Payload,
        ContentRepresentation::{CanonicalJsonV1, RawJsonUtf8},
        ContentSource::CanonicalMessageBlock,
    };
    let payload = |representation| {
        call.content
            .iter()
            .map(|binding| binding.content_ref.as_ref())
            .find(|reference| {
                reference.representation == representation
                    && matches!(
                        reference.source,
                        CanonicalMessageBlock {
                            component: Payload,
                            ..
                        }
                    )
            })
    };
    let mut reference = payload(RawJsonUtf8)
        .filter(|raw| raw.readable_end > 0)
        .or_else(|| payload(CanonicalJsonV1))?
        .clone();
    if let CanonicalMessageBlock { locator, .. } = &mut reference.source {
        *locator = CanonicalContentLocator::ByLedgerPosition { position: ledger };
    }
    Some(reference)
}

fn arguments(
    connection: &Connection,
    conversation: &ConversationId,
    reference: Option<&rustx_observation::content::ContentRef>,
    ledger: u64,
    raw: Option<&std::collections::BTreeMap<u32, String>>,
    call: &rustx_transcript::tools::types::ToolCall,
) -> Result<Option<String>, StoreError> {
    let Some(reference) = reference.filter(|reference| reference.readable_end <= 1024) else {
        return Ok(None);
    };
    if reference.representation == ContentRepresentation::CanonicalJsonV1 {
        return String::from_utf8(super::content::canonical_json(&call.arguments)?)
            .map(Some)
            .map_err(|error| storage(error.to_string()));
    }
    if let (Some(raw), ContentSource::CanonicalMessageBlock { block_index, .. }) =
        (raw, &reference.source)
    {
        return Ok(raw.get(&block_index.get()).cloned());
    }
    let (bytes, _) = crate::sqlite::content::canonical_read_bytes_at_position(
        connection,
        conversation,
        reference,
        0,
        1024,
        ledger,
    )?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|error| storage(error.to_string()))
}
