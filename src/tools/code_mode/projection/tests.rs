use base64::{Engine as _, engine::general_purpose::STANDARD};
use rustx_code_mode_protocol::Output;
use serde_json::json;

use super::{Projection, block, preview};
use crate::scripted_suites::common;
use crate::tools::ToolExecutionContext;
use rustx_host::tools::terminal;
use rustx_transcript::tools::types::{
    ManagedOutputContinuation, ToolExecutionStatus, ToolResultContent,
};
use {
    rustx_transcript::runtime::cancellation::{CancellationSignal, ExecutionCancellation},
    rustx_transcript::runtime::types::CancellationReason,
};

fn context(fixture: &common::NativeFixture) -> ToolExecutionContext<'_> {
    let runtime = &fixture.runtime;
    ToolExecutionContext::new(
        runtime.conversation_id(),
        None,
        ExecutionCancellation::detached(
            CancellationSignal::new(),
            CancellationReason::UserRequested,
        ),
        runtime.workspace(),
        &common::NoopProgress,
        runtime.artifacts(),
        runtime.tool_output(),
        runtime.environment(),
    )
}

fn text(content: &ToolResultContent) -> &str {
    let ToolResultContent::Text(block) = content else {
        panic!("expected text")
    };
    &block.text
}

fn png() -> Vec<u8> {
    let mut bytes = Vec::new();
    png::Encoder::new(&mut bytes, 1, 1)
        .write_header()
        .unwrap()
        .write_image_data(&[128])
        .unwrap();
    bytes
}

#[test]
fn preview_counts_utf16_and_keeps_whole_scalars_at_both_ends() {
    assert!(preview(&["🦀🦀"], 1, 8).is_none());
    let (output, bytes) = preview(&["🦀", "🦀"], 1, 9).unwrap();
    assert_eq!(bytes, 9);
    assert!(output.starts_with('🦀') && output.ends_with('🦀'));
    assert!(output.contains("1 byte omitted"));
    let (output, _) = preview(&["a🦀🦀z"], usize::MAX, 8).unwrap();
    assert!(output.starts_with('a') && output.ends_with('z'));
    assert!(!output.contains('🦀'));
    assert!(preview(&[], 0, 0).is_none());
}

#[tokio::test]
async fn failure_keeps_prior_output_and_a_single_trailing_console_block() {
    let fixture = common::native_fixture();
    let mut projection = Projection::new(10_000);
    for output in [
        Output::Console {
            line: "first".into(),
        },
        Output::Text {
            value: json!("unquoted\ntext"),
        },
        Output::Console {
            line: "last".into(),
        },
        Output::Return {
            value: json!([false, 0, null]),
        },
    ] {
        projection.append(output).unwrap();
    }
    let error = projection
        .append(Output::Image {
            data: "!".into(),
            mime_type: "image/png".into(),
        })
        .unwrap_err();
    let status = ToolExecutionStatus::Failed { error };
    let mut result = terminal(status.clone());
    result.content.push(block("Wall time".into()));
    projection.finish(&context(&fixture), &mut result).await;
    assert_eq!(result.status, status);
    assert_eq!(
        result.content.iter().map(text).collect::<Vec<_>>(),
        [
            "Wall time",
            "==> text 1/2 <==\nunquoted\ntext",
            "==> text 2/2 <==\n[false,0,null]",
            "<console_output>\nfirst\nlast\n</console_output>",
        ]
    );
    assert!(result.managed_output.is_none() && result.truncation.is_none());
}

#[tokio::test]
async fn unavailable_client_retains_preview_image_and_business_outcome() {
    let fixture = common::native_fixture();
    let mut projection = Projection::new(2);
    projection
        .append(Output::Text {
            value: json!("HEAD hidden TAIL"),
        })
        .unwrap();
    projection
        .append(Output::Image {
            data: STANDARD.encode(png()),
            mime_type: "image/png".into(),
        })
        .unwrap();
    let mut result = terminal(ToolExecutionStatus::Success);
    projection.finish(&context(&fixture), &mut result).await;
    assert_eq!(result.status, ToolExecutionStatus::Success);
    assert!(
        matches!(result.managed_output.as_deref(), Some(ManagedOutputContinuation::Unavailable { diagnostic }) if !diagnostic.is_empty())
    );
    assert!(text(&result.content[0]).starts_with("HEAD"));
    assert!(text(&result.content[0]).ends_with("TAIL"));
    assert!(text(&result.content[1]).contains("could not be saved"));
    assert!(matches!(result.content[2], ToolResultContent::Image(_)));
}

#[tokio::test]
async fn spill_preserves_the_entire_emitted_transcript_even_on_timeout() {
    let fixture = common::native_fixture_with_execution(Vec::new());
    let mut projection = Projection::new(2);
    let first = format!("HEAD!{}", "🦀".repeat(20_000));
    projection
        .append(Output::Text {
            value: json!(first),
        })
        .unwrap();
    projection
        .append(Output::Console {
            line: "message".into(),
        })
        .unwrap();
    let mut result = terminal(ToolExecutionStatus::TimedOut);
    projection.finish(&context(&fixture), &mut result).await;
    assert_eq!(result.status, ToolExecutionStatus::TimedOut);
    let expected = format!("{first}\n<console_output>\nmessage\n</console_output>");
    let Some(ManagedOutputContinuation::Complete { locator }) = result.managed_output.as_deref()
    else {
        panic!("missing completed publication")
    };
    assert!(locator.is_absolute());
    assert_eq!(std::fs::read_to_string(locator).unwrap(), expected);
    assert_eq!(
        result.truncation.unwrap().original_bytes,
        Some(expected.len() as u64)
    );
    assert!(text(&result.content[0]).starts_with("HEAD"));
    assert!(text(&result.content[0]).ends_with("put>"));
}

#[tokio::test]
async fn images_keep_their_position_and_reuse_a_real_client_original() {
    let fixture = common::native_fixture_with_execution(Vec::new());
    let bytes = png();
    let image = || Output::Image {
        data: STANDARD.encode(&bytes),
        mime_type: "image/png".into(),
    };
    let mut projection = Projection::new(10_000);
    for output in [
        image(),
        Output::Text {
            value: json!("middle"),
        },
        image(),
    ] {
        projection.append(output).unwrap();
    }
    let mut result = terminal(ToolExecutionStatus::Success);
    projection.finish(&context(&fixture), &mut result).await;
    assert_eq!(result.content.len(), 5);
    let label = text(&result.content[0]);
    let path = label
        .strip_prefix("[Image saved to ")
        .unwrap()
        .strip_suffix(" (image/png)]")
        .unwrap();
    assert!(std::path::Path::new(path).is_absolute());
    assert_eq!(std::fs::read(path).unwrap(), bytes);
    assert_eq!(text(&result.content[2]), "middle");
    assert_eq!(text(&result.content[3]), label);
    let ToolResultContent::Image(view) = &result.content[1] else {
        panic!("missing image")
    };
    assert_eq!(
        fixture
            .runtime
            .artifacts()
            .read_bounded(&view.artifact_id)
            .unwrap(),
        bytes
    );
    assert_eq!(result.content[1], result.content[4]);
    assert!(
        !result
            .model_facing_projection()
            .as_text()
            .contains(&STANDARD.encode(&bytes))
    );
}
