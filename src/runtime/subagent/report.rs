//! A child hands off the exact final assistant of its concluding attempt. Only
//! the bounded inline form crosses IPC. The parent resolves larger answers from
//! that child's committed history before freezing its own immutable delivery.

use std::io::Write as _;

use rustx_types::runtime::subagent::{ChildReport, ChildReportSource};

use super::REPORT_INLINE_BYTES;
use super::ipc::{ChildResultStatus, ResultFrame};
use crate::durable::ConversationStore;
use crate::durable::presentation::{FactQuery, FactScope};
use crate::events::types::RuntimeEvent;
use crate::message::types::{AssistantContentBlock, MessageBlock};
use crate::runtime::identity::{AttemptId, MessageId};
use crate::tools::ArtifactStore;

fn final_answer(store: &dyn ConversationStore, attempt: &AttemptId) -> Option<(MessageId, String)> {
    let facts = store
        .read_presentation_events(&FactQuery {
            scope: FactScope::Attempt(attempt.clone()),
            kinds: vec!["assistant_message_committed"],
            before: None,
            after: 0,
            ascending: false,
            through: store.presentation_frontier().ok()?,
            limit: 1,
        })
        .ok()?;
    let RuntimeEvent::AssistantMessageCommitted { message_id, .. } = &facts.first()?.event else {
        return None;
    };
    let MessageBlock::Assistant(assistant) = store
        .load_messages(std::slice::from_ref(message_id))
        .ok()?
        .pop()?
    else {
        return None;
    };
    if assistant.aborted || assistant.id != *message_id {
        return None;
    }
    let answer: String = assistant
        .content
        .into_iter()
        .filter_map(|block| match block {
            AssistantContentBlock::Text(text) => Some(text.text),
            _ => None,
        })
        .collect();
    (!answer.is_empty()).then_some((assistant.id, answer))
}

pub(crate) fn final_frame(
    store: &dyn ConversationStore,
    attempt: AttemptId,
) -> Option<ResultFrame> {
    let (message, answer) = final_answer(store, &attempt)?;
    Some(answer_frame(attempt, message, answer))
}

fn answer_frame(attempt_id: AttemptId, message_id: MessageId, answer: String) -> ResultFrame {
    let source = ChildReportSource::new(attempt_id, message_id, &answer);
    ResultFrame {
        status: ChildResultStatus::Succeeded,
        report: Some(source),
        content: (answer.len() <= REPORT_INLINE_BYTES).then_some(answer),
        diagnostic: None,
    }
}

/// The driver is already reaped and this Agent cannot resume until publication.
/// Reject a reference to a prior attempt even if the same Agent authored it.
pub(super) fn resolve(
    store: &dyn ConversationStore,
    source: &ChildReportSource,
) -> Result<String, String> {
    let terminals = store
        .read_presentation_events(&FactQuery {
            scope: FactScope::All,
            kinds: vec!["attempt_started", "attempt_completed"],
            before: None,
            after: 0,
            ascending: false,
            through: store
                .presentation_frontier()
                .map_err(|error| error.to_string())?,
            limit: 1,
        })
        .map_err(|error| error.to_string())?;
    if !matches!(terminals.first().map(|fact| &fact.event), Some(RuntimeEvent::AttemptCompleted { attempt_id, .. }) if attempt_id == &source.attempt_id)
    {
        return Err("the child report does not name its concluding completed attempt".into());
    }
    let (message, answer) = final_answer(store, &source.attempt_id)
        .ok_or("the child report's final assistant is unavailable")?;
    if message != source.message_id || !source.matches(&answer) {
        return Err("the child report differs from its canonical final assistant".into());
    }
    Ok(answer)
}

#[cfg(test)]
pub(crate) fn fixture_source(answer: &str) -> ChildReportSource {
    ChildReportSource::new(
        AttemptId::new("scripted-attempt"),
        MessageId::new("scripted-message"),
        answer,
    )
}

/// Use the streaming writer, since a canonical report can exceed both the
/// one-shot Artifact transfer budget and the control channel frame budget.
pub(super) fn seal(
    store: &ArtifactStore,
    source: ChildReportSource,
    answer: &str,
) -> Result<ChildReport, String> {
    let id = store.create_artifact().map_err(|error| error.to_string())?;
    let mut writer = store.open_writer(&id).map_err(|error| error.to_string())?;
    writer
        .write_all(answer.as_bytes())
        .map_err(|error| error.to_string())?;
    writer.finish().map_err(|error| error.to_string())?;
    Ok(ChildReport {
        source,
        artifact_id: Some(id),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_inline_threshold_counts_utf8_bytes_without_losing_the_tail() {
        for size in [
            REPORT_INLINE_BYTES - 1,
            REPORT_INLINE_BYTES,
            REPORT_INLINE_BYTES + 1,
        ] {
            for tail in ["Z", "🦀"] {
                let answer = format!("{}{tail}", "x".repeat(size - tail.len()));
                let frame = answer_frame(
                    AttemptId::new("turn"),
                    MessageId::new("final"),
                    answer.clone(),
                );
                let source = frame.report.unwrap();
                assert_eq!(source.bytes, size as u64);
                assert!(source.matches(&answer));
                assert_eq!(
                    frame.content.as_ref(),
                    (size <= REPORT_INLINE_BYTES).then_some(&answer)
                );
                assert!(!source.matches(&answer[..size - tail.len()]));
            }
        }
    }
}
