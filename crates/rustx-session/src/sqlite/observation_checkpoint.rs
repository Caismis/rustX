//! One transaction for the bounded domains consumed by live checkpoint refresh.
//! The transcript establishes the native cut proof reused by response decoration.
use super::{StoreError, Transaction};
use crate::observation::{CheckpointHead, ObservationReadCut};
use crate::response_completed as response;
use rustx_identity::ConversationId;

#[cfg(test)]
pub fn read(
    transaction: &Transaction<'_>,
    conversation: &ConversationId,
    cut: &ObservationReadCut,
    through: u64,
    limit: usize,
) -> Result<CheckpointHead, StoreError> {
    load(transaction, conversation, cut, through, limit, false).map(|(head, _)| head)
}

pub(super) fn load(
    transaction: &Transaction<'_>,
    conversation: &ConversationId,
    cut: &ObservationReadCut,
    through: u64,
    limit: usize,
    mount: bool,
) -> Result<(CheckpointHead, Option<super::mounted::Window>), StoreError> {
    let validated = super::observation::ValidatedCut::new(transaction, conversation, cut)?;
    if cut.read.mutation_revision != validated.actual().read.mutation_revision {
        return Err(StoreError::ObservationCutExpired);
    }
    let (headers, mut evidence) = super::observation::transcript_validated(&validated, limit)?;
    let mut retained = mount.then(|| headers.clone());
    let mut transcript = crate::observation::transcript::transcript_header_view(headers);
    response::validate_decoration_cut(&transcript, through)?;
    #[cfg(any(test, feature = "test-hooks"))]
    after_transcript();
    let selections = response::response_page_selections(&transcript);
    let mut statistics =
        super::observation_statistics::seed(transaction, through, validated.head.lineage);
    let (items, running) = super::observation_response::read_items(
        validated.connection()?,
        cut,
        &selections,
        std::mem::take(&mut evidence.owners),
        statistics.as_mut().ok(),
        &mut evidence.recovery,
    )?;
    transcript.model_recovery = evidence.recovery.view(cut, 0).map(std::sync::Arc::new);
    if let Some(headers) = &mut retained {
        headers
            .model_recovery
            .clone_from(&transcript.model_recovery);
    }
    let statistics = statistics?;
    let facts = crate::observation::ResponsePage {
        items,
        statistics: Some(statistics.statistics()),
    };
    let seed = retained.map(|headers| {
        let items = selections
            .iter()
            .map(|s| s.cursor)
            .zip(facts.items.iter().cloned())
            .collect();
        (headers, items)
    });
    response::apply_page_facts(&mut transcript, through, facts)?;
    let connection = validated.connection()?;
    let occupancy = super::observation_occupancy::at(connection, through, validated.head.lineage)?;
    let trace_total = if through == validated.actual().read.journal {
        validated.head.trace_total
    } else {
        super::observation_statistics::trace_total(connection, through)?
    };
    let projection_head =
        super::observation_projection::at(connection, through, validated.head.lineage)?;
    let head = CheckpointHead {
        transcript_rows: prepared_rows(conversation, &transcript),
        transcript,
        occupancy,
        trace_total,
        projection_head,
    };
    let window = if let Some((headers, items)) = seed {
        let mut window =
            super::mounted::Window::new(limit, headers, head.clone(), items, statistics, evidence);
        window.resume(connection, running, &selections)?;
        Some(window)
    } else {
        None
    };
    Ok((head, window))
}

pub(super) fn prepared_rows(
    conversation: &ConversationId,
    transcript: &crate::observation::transcript::ViewTranscriptPage,
) -> Vec<crate::observation::transcript::PreparedTranscriptRow> {
    transcript
        .entries
        .iter()
        .map(|entry| {
            crate::observation::transcript::PreparedTranscriptRow::new(
                conversation.clone(),
                entry.clone(),
            )
        })
        .collect()
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static READ_PROBE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}
#[cfg(any(test, feature = "test-hooks"))]
pub fn probe_after_transcript(probe: impl FnOnce() + 'static) {
    READ_PROBE.with(|slot| *slot.borrow_mut() = Some(Box::new(probe)));
}
#[cfg(any(test, feature = "test-hooks"))]
fn after_transcript() {
    let probe = READ_PROBE.with(|slot| slot.borrow_mut().take());
    if let Some(probe) = probe {
        probe();
    }
}
