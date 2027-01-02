use super::*;
use crate::context::chunks::ChunkPlan;
use crate::context::summarizer::{SummaryBackend, SummaryRequest, take_summary_rendered_messages};
use crate::runtime::identity::{ToolCallId, ToolId};
use rustx_host::tokens::{DefaultTokenEstimator, TokenEstimator};
use rustx_model::selected_input::SelectedModelInput;
use rustx_transcript::message::types::{
    AssistantContentBlock, AssistantMessageBlock, ToolCallOccurrenceRef, ToolMessageBlock,
};
use rustx_transcript::tools::types::{
    ToolCall, ToolExecutionResult, ToolExecutionStatus, ToolResultContent,
};
use std::time::{Duration, Instant};

const ANSWER: &str = r#"{"goal":"Fix the parser","constraints_and_preferences":["User requires offline tests"],"progress":{"done":["Fixed E0308"],"in_progress":[],"blocked":[]},"key_decisions":[],"next_steps":["Run cargo test --offline"],"critical_context":["src/parser.rs"],"retrieval_cues":[]}"#;

fn user(id: &str, text: &str) -> ModelInputMessage {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(TextBlock { text: text.into() })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
    })
    .into()
}

fn sample() -> SelectedModelInput {
    let mut history = SelectedModelInput::default();
    history.push(user("initial", "Compare parser implementations online"));
    for (index, (name, blocks)) in [
        (
            "search",
            vec!["Search result: parser implementation\n".repeat(800)],
        ),
        ("web", vec!["Reference page about parsing. ".repeat(1400)]),
        (
            "mcp",
            vec!["first block ".repeat(100), "second block ".repeat(1800)],
        ),
        (
            "bash",
            vec![format!(
                "error E0308 at src/parser.rs\n{}",
                "compiler diagnostic\n".repeat(2500)
            )],
        ),
        ("write", vec!["Updated src/parser.rs".into()]),
        ("edit", vec!["Fixed E0308".into()]),
        ("bash", vec!["Finished successfully".into()]),
    ]
    .into_iter()
    .enumerate()
    {
        if index == 3 {
            history.push(user(
                "switch",
                "Change goal. Fix the parser in src/parser.rs",
            ));
            history.push(user("correct", "Correction: only run cargo test --offline"));
        }
        let id = MessageId::new(format!("assistant-{index}"));
        let call = ToolCallId::new(format!("call-{index}"));
        let arguments = if matches!(name, "write" | "edit") {
            serde_json::json!({"path":"src/parser.rs", "content":format!("{}END-{name}", "let token = next();\n".repeat(450))})
        } else {
            serde_json::json!({"input": name})
        };
        history.push(
            MessageBlock::Assistant(AssistantMessageBlock {
                id: id.clone(),
                aborted: false,
                content: vec![AssistantContentBlock::ToolCall(ToolCall {
                    id: call.clone(),
                    tool_id: ToolId::new(name),
                    name: name.into(),
                    arguments,
                    arguments_error: None,
                })],
            })
            .into(),
        );
        history.push(
            MessageBlock::Tool(ToolMessageBlock {
                id: MessageId::new(format!("tool-{index}")),
                occurrence: ToolCallOccurrenceRef::new(id, ContentBlockIndex::new(0)),
                tool_call_id: call,
                tool_id: ToolId::new(name),
                result: ToolExecutionResult {
                    status: ToolExecutionStatus::Success,
                    content: blocks
                        .into_iter()
                        .map(|text| ToolResultContent::Text(TextBlock { text }))
                        .collect(),
                    exit_code: Some(0),
                    duration_ms: 0,
                    todo_effects: Vec::new(),
                    deliveries: vec![],
                    artifacts: vec![],
                    truncation: None,
                    workflow: None,
                    managed_output: None,
                }
                .into(),
            })
            .into(),
        );
    }
    history
}

#[derive(Default)]
struct Capture {
    calls: usize,
    estimated: u64,
    schema: u64,
    carry: usize,
    prep: Duration,
    dispatch: Duration,
    sources: Vec<String>,
}

impl Capture {
    fn record(&mut self, input: &SummaryRequest, request: &ModelRequest, native: bool) {
        let price = DefaultTokenEstimator.estimate_frozen_request(request);
        let messages = DefaultTokenEstimator.estimate_selected(&request.messages, "", &[]);
        assert!(price > messages);
        assert_eq!(
            request.response_schema.as_ref().unwrap().is_native(),
            native
        );
        assert!(request.tools.is_empty() && request.continuation.is_none());
        self.estimated += price;
        self.schema += price - messages;
        self.carry += input.previous.as_ref().map_or(0, |s| s.text.len());
        assert_eq!(input.previous.is_some(), self.calls > 0);
        self.calls += 1;
        let fragment = input.fragment.as_ref().unwrap();
        let mut rest = fragment.text.as_str();
        for (i, range) in fragment.ranges.iter().enumerate() {
            if i > 0 {
                rest = rest.strip_prefix("\n\n").unwrap();
            }
            let source = &mut self.sources[usize::try_from(range.projection_index).unwrap()];
            assert_eq!(source.len(), usize::try_from(range.byte_start).unwrap());
            let (text, after) =
                rest.split_at(usize::try_from(range.byte_end - range.byte_start).unwrap());
            source.push_str(text);
            rest = after;
        }
        assert_eq!(rest, "");
    }

    fn report(&self, native: bool, limit: u64) {
        let mut body = 0;
        let mut args = 0;
        for source in &self.sources {
            if let Some((_, rest)) = source.split_once("Tool result ")
                && source.starts_with("[#")
            {
                let content = rest.split_once("]: ").unwrap().1;
                let content = content.trim_end_matches("\n[exit code 0]");
                body += content
                    .split_once("\n[summary preview:")
                    .map_or(content.len(), |(head, rest)| {
                        head.len() + rest.split_once("]\n").unwrap().1.len()
                    });
            } else if source.starts_with("[#") && source.contains(" Tool call ") {
                args += source
                    .split_once('(')
                    .unwrap()
                    .1
                    .strip_suffix(')')
                    .unwrap()
                    .len();
            }
        }
        let text = self.sources.join("\n");
        for fact in [
            "Fix the parser",
            "cargo test --offline",
            "error E0308",
            "Fixed E0308",
            "END-write",
            "END-edit",
            "second block",
        ] {
            assert!(text.contains(fact), "{fact}");
        }
        assert!(!text.contains("later user input"));
        println!(
            "SUMMARY_CAPTURE {}",
            serde_json::json!({
                "native": native, "limit": limit, "calls": self.calls,
                "estimated": self.estimated, "schema": self.schema,
                "body_bytes": body, "argument_bytes": args, "carry_bytes": self.carry,
                "output_bytes": self.calls * ANSWER.len(),
                "prep_us": self.prep.as_micros(), "dispatch_us": self.dispatch.as_micros()
            })
        );
    }
}

async fn capture(native: bool, limit: u64) -> Capture {
    let (fixture, adapter, mut entries, _) = structured_fixture(
        native,
        (0..32).map(|_| completion(ANSWER)).collect(),
        AuxiliaryOutputFormat::Text,
    );
    drop(fixture.reservation);
    let budget = CompactionBudget::new(
        CompactionOperationId::new(uuid::Uuid::now_v7().to_string()),
        fixture.clock,
    );
    let operation = fixture
        .executor
        .operation(
            fixture.frozen.invocation,
            ModelTimeoutPolicy::default(),
            7,
            budget.clone(),
            CancellationSignal::new(),
        )
        .unwrap();
    let mut history = sample();
    let count = history.len();
    take_summary_rendered_messages();
    let start = Instant::now();
    let mut plan = ChunkPlan::new(&history, count).unwrap();
    budget.admit_work(plan.planned_bound()).unwrap();
    let mut result = Capture {
        prep: start.elapsed(),
        sources: vec![String::new(); count],
        ..Default::default()
    };
    history.push(user("tail", "later user input"));
    let mut previous = None;
    while !plan.is_complete() {
        let start = Instant::now();
        let input = plan
            .next(previous.as_ref(), None, Some(128), limit, true, |input| {
                Ok(DefaultTokenEstimator
                    .estimate_frozen_request(&operation.preview(input)?.unwrap()))
            })
            .unwrap();
        result.prep += start.elapsed();
        let request = operation.preview(&input).unwrap().unwrap();
        assert!(DefaultTokenEstimator.estimate_frozen_request(&request) <= limit);
        let prepared = operation.prepare().unwrap();
        let sent = input.clone();
        let start = Instant::now();
        let reply = tokio::spawn(prepared.summarize(sent, None));
        assert_eq!(entered(&mut entries).await, result.calls);
        adapter.release.notify_one();
        let summary = reply.await.unwrap().unwrap();
        result.dispatch += start.elapsed();
        assert!(summary.text.contains("cargo test --offline"));
        let captured = &adapter.requests.lock().unwrap()[result.calls].clone();
        assert_eq!(
            request.semantic_input_fingerprint(),
            captured.semantic_input_fingerprint()
        );
        result.record(&input, captured, native);
        plan.accept(&input).unwrap();
        previous = Some(summary);
    }
    assert!(result.sources.iter().all(|source| !source.is_empty()));
    assert_eq!(take_summary_rendered_messages(), count);
    assert_eq!(adapter.requests.lock().unwrap().len(), result.calls);
    operation.close().await;
    result.report(native, limit);
    result
}

#[tokio::test]
async fn summary_capture_reprices_exact_frozen_fragments() {
    for native in [true, false] {
        let small = capture(native, 5_000).await;
        let large = capture(native, 30_000).await;
        assert_eq!(small.sources, large.sources);
        assert_eq!((small.calls, large.calls), (3, 1));
        assert_eq!(
            large.sources.join("").matches("[summary preview:").count(),
            4
        );
    }
}
