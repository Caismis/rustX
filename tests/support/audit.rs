//! Shared architectural assertions for the scripted suites.
//!
//! These are the Agent Loop settlement invariants every scripted scenario
//! relies on, owned once here instead of restated per suite:
//!
//! - exactly one attempt terminal ([`assert_single_terminal`]);
//! - the terminal event is the last event of the trace;
//! - the platform `AttemptOutcome` corresponds to the terminal fact
//!   ([`assert_outcome`] over the durable audit view, which derefs to the
//!   in-memory execution result);
//! - exact recorded traces ([`assert_trace`]).

use rustx::events::types::{AttemptOutcome, RuntimeEvent};
use rustx::message::types::{
    ContextKind, InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};

use crate::scripted_suites::common::DurableExecutionAudit;

use rustx::message::types::AssistantContentBlock;
use rustx::model::ModelInputMessage;

pub(crate) fn assert_primary_input_trace(
    store: &dyn rustx::durable::ConversationStore,
    adoptions: &[bool],
) -> Vec<rustx::observation::trace::TraceRequestInputRelation> {
    use rustx::observation::trace::{TraceKind, TraceRequestPredecessor};
    use rustx::runtime_client::trace::TraceProjection;

    let snapshots = store.read_request_snapshots(None, 32).unwrap().snapshots;
    assert_eq!(snapshots.len(), adoptions.len(), "committed primary starts");
    let trace = TraceProjection::new(store).unwrap();
    let mut cursor = None;
    let mut rows = Vec::new();
    loop {
        let page = trace.page(cursor.as_ref(), 32).unwrap();
        rows.extend(
            page.records
                .into_iter()
                .rev()
                .filter(|row| row.kind == TraceKind::Request),
        );
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    rows.reverse();
    assert_eq!(rows.len(), adoptions.len(), "request input entries");
    let mut relations = Vec::new();
    for (index, (row, snapshot)) in rows.into_iter().zip(&snapshots).enumerate() {
        let input = row.request.expect("primary request summary");
        assert_eq!(input.request_id.as_ref(), Some(&snapshot.request_id));
        assert_eq!(
            row.location.attempt_id.as_ref(),
            Some(&snapshot.identity.attempt_id)
        );
        assert_eq!(row.location.step_id.as_ref(), Some(&snapshot.identity.turn));
        assert_eq!(input.retry_number, snapshot.identity.retry_number);
        match input.predecessor {
            TraceRequestPredecessor::NotApplicable => assert_eq!(index, 0),
            TraceRequestPredecessor::Available { request_id, .. } => {
                assert_eq!(request_id.as_ref(), Some(&snapshots[index - 1].request_id));
            }
            TraceRequestPredecessor::Unavailable { .. } => {
                panic!("fixture predecessor is readable")
            }
        }
        assert_eq!(
            input.compaction_adoption.is_some(),
            adoptions[index],
            "adoption at primary {index}"
        );
        if let Some(adoption) = input.compaction_adoption {
            assert_eq!(
                Some(adoption.checkpoint_id),
                snapshot.history_cut.checkpoint_id
            );
            assert_eq!(adoption.summary_ordinal, 0);
        }
        relations.push(input.input_relation);
    }
    relations
}

pub(crate) fn assistant_texts(audit: &DurableExecutionAudit) -> Vec<String> {
    audit
        .messages()
        .iter()
        .filter_map(|message| match message {
            MessageBlock::Assistant(assistant) => Some(
                assistant
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        AssistantContentBlock::Text(text) => Some(text.text.clone()),
                        _ => None,
                    })
                    .collect::<String>(),
            ),
            _ => None,
        })
        .collect()
}

/// Every message the model was ever asked to reason over, across all physical
/// requests: the reconstruction projection a later turn actually receives.
pub(crate) fn reconstructed_request_text(model: &super::fake::FakeModel) -> String {
    model
        .requests()
        .iter()
        .flat_map(|request| request.messages.iter())
        .map(|message| match message {
            ModelInputMessage::Canonical(block) => {
                serde_json::to_string(block).expect("canonical message serializes")
            }
            ModelInputMessage::RequestOnly(context) => {
                serde_json::to_string(context).expect("request-only context serializes")
            }
            ModelInputMessage::Derived(context) => {
                serde_json::to_string(context).expect("derived context serializes")
            }
        })
        .collect()
}

/// The runtime feedback text a request carries as its request-only tail.
///
/// Runtime feedback is always the last request message, never part of the
/// Effective System Prompt, so the prompt and history stay a cacheable
/// prefix.
pub(crate) fn runtime_feedback(request: &rustx::model::types::ModelRequest) -> Option<String> {
    let feedback = request
        .messages
        .iter()
        .enumerate()
        .find_map(|(index, message)| {
            matches!(
                message,
                ModelInputMessage::RequestOnly(
                    rustx::model::RequestOnlyModelContext::RuntimeFeedback { .. }
                )
            )
            .then_some(index)
        })?;
    assert_eq!(
        feedback + 1,
        request.messages.len(),
        "runtime feedback is the request-only tail"
    );
    let ModelInputMessage::RequestOnly(rustx::model::RequestOnlyModelContext::RuntimeFeedback {
        text,
    }) = &request.messages[feedback]
    else {
        unreachable!("located above");
    };
    Some(text.clone())
}

/// One permission reminder is an admitted Runtime User fact in canonical history.
pub(crate) fn assert_permission_reminder(messages: &[MessageBlock]) -> &UserMessageBlock {
    let reminders = messages
        .iter()
        .filter_map(|message| match message {
            MessageBlock::User(user)
                if user.content.iter().any(|block| {
                    matches!(block, UserContentBlock::Text(text)
                if text.text.starts_with("<system-reminder>\nExecution permission mode:"))
                }) =>
            {
                Some(user)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(reminders.len(), 1, "one canonical permission reminder");
    let reminder = reminders[0];
    assert_eq!(reminder.source, UserSource::Runtime);
    assert_eq!(
        reminder.kind,
        InboundKind::Context(ContextKind::NativeEnvironment)
    );
    let [UserContentBlock::Text(text)] = reminder.content.as_slice() else {
        panic!("the permission reminder is one native text block");
    };
    assert!(text.text.ends_with("\n</system-reminder>"));
    reminder
}

/// The terminal events of an attempt.
pub(crate) fn terminal_events(events: &[RuntimeEvent]) -> Vec<&RuntimeEvent> {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                RuntimeEvent::AttemptCompleted { .. }
                    | RuntimeEvent::AttemptCancelled { .. }
                    | RuntimeEvent::AttemptTimedOut { .. }
                    | RuntimeEvent::AttemptLimitExceeded { .. }
                    | RuntimeEvent::AttemptFailed { .. }
            )
        })
        .collect()
}

/// Asserts exactly one terminal event and that it is the last event.
pub(crate) fn assert_single_terminal(events: &[RuntimeEvent]) -> &RuntimeEvent {
    let terminals = terminal_events(events);
    assert_eq!(terminals.len(), 1, "exactly one terminal event");
    assert_eq!(
        events.last(),
        Some(terminals[0]),
        "no runtime events may follow the terminal event"
    );
    terminals[0]
}

/// Asserts the platform outcome equals the outcome of the terminal event.
pub(crate) fn assert_outcome(result: &DurableExecutionAudit, expected: &AttemptOutcome) {
    assert_eq!(result.outcome, *expected, "platform outcome mismatch");
    let terminal = result.event_history.last().expect("terminal event");
    assert_eq!(
        AttemptOutcome::from_terminal_event(terminal),
        Some(expected.clone()),
        "outcome must match the terminal event"
    );
}

/// Asserts the exact recorded trace.
pub(crate) fn assert_trace(events: &[RuntimeEvent], expected: &[RuntimeEvent]) {
    assert_eq!(
        events,
        expected,
        "trace mismatch:\nactual:   {}\nexpected: {}",
        describe_trace(events),
        describe_trace(expected)
    );
}

fn describe_trace(events: &[RuntimeEvent]) -> String {
    events
        .iter()
        .map(|event| serde_json::to_string(event).expect("serialize event"))
        .collect::<Vec<_>>()
        .join("\n          ")
}
