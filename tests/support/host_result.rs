use rustx_events::types::RuntimeEvent;
use rustx_session::Session;
use rustx_transcript::message::types::MessageBlock;
use rustx_transcript::tools::invocation::NativeInvocationFact;
use rustx_transcript::tools::types::ToolExecutionResult;
use rustx_transcript::tools::types::ToolInvocationId;

pub(super) fn completed(store: &Session, canonical: &[MessageBlock]) -> ToolExecutionResult {
    let mut calls = canonical.iter().filter_map(|message| match message {
        MessageBlock::Tool(tool) => Some(tool),
        _ => None,
    });
    let script = calls.next().expect("canonical script");
    assert!(calls.next().is_none());
    let page = store.read_events(None, 128).unwrap();
    assert!(page.events.len() < 128, "complete callback journal");
    let mut receipts = page
        .events
        .into_iter()
        .filter_map(|entry| match entry.event {
            RuntimeEvent::NativeToolInvocation {
                invocation_id:
                    ToolInvocationId::Programmatic {
                        parent,
                        child_sequence,
                        ..
                    },
                tool_id,
                fact: NativeInvocationFact::Completed { result, status },
            } => {
                assert_eq!(parent, script.occurrence);
                assert_eq!(child_sequence, 1);
                assert!(tool_id.as_str().starts_with("tool-host_"));
                let child = result.expect("native callback result");
                assert_eq!(status, child.status);
                Some(*child)
            }
            _ => None,
        });
    let receipt = receipts.next().expect("completed native Host callback");
    assert!(receipts.next().is_none(), "no second Host invocation");
    receipt
}
