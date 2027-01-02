use std::time::Instant;

use super::{ModelInputMessage, ModelProtocol, ModelRequest, append, oracle, request};
use crate::tokens::{DefaultTokenEstimator, TokenEstimator};
use rustx_identity::{ConversationId, MessageId};
use rustx_model::selected_input::PreparationReads;
use rustx_transcript::message::types::{MessageBlock, UserContentBlock};

fn history(tokens: usize, protocol: ModelProtocol) -> ModelRequest {
    let mut input = request();
    input.invocation.protocol = protocol;
    input.effective_system_prompt = "Read the file and check the returned content.".to_owned();
    for turn in 0..tokens / 1000 {
        append(&mut input, turn, false, false);
        let ModelInputMessage::Canonical(MessageBlock::User(user)) = &mut input.messages[turn * 2]
        else {
            unreachable!()
        };
        user.id = MessageId::new(format!("request-{turn}"));
    }
    let mut messages = input.messages.to_vec();
    let base = DefaultTokenEstimator::serialized_bytes(
        &messages,
        &input.effective_system_prompt,
        &input.tools,
    );
    let padding = tokens * 4 - usize::try_from(base).unwrap();
    let users = messages.len() / 2;
    for (i, item) in messages.iter_mut().step_by(2).enumerate() {
        let ModelInputMessage::Canonical(MessageBlock::User(user)) = item else {
            unreachable!()
        };
        let UserContentBlock::Text(text) = &mut user.content[0] else {
            unreachable!()
        };
        text.text
            .push_str(&"x".repeat(padding / users + usize::from(i < padding % users)));
    }
    input.messages = messages.into();
    assert_eq!(estimate(&input), u64::try_from(tokens).unwrap());
    input
}

fn estimate(input: &ModelRequest) -> u64 {
    DefaultTokenEstimator.estimate_selected(
        &input.messages,
        &input.effective_system_prompt,
        &input.tools,
    )
}

fn cpu() -> i64 {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    time.tv_sec * 1_000_000_000 + time.tv_nsec
}

fn select(input: &mut ModelRequest) {
    let owner = ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    input.messages = input
        .messages
        .freeze(&owner)
        .messages_with_preparation(&input.messages);
}

fn continue_response(input: &mut ModelRequest) {
    use rustx_identity::RequestId;
    use rustx_transcript::message::types::{
        AssistantContentBlock, AssistantMessageBlock, ReasoningBlock,
    };
    use {
        rustx_model::accepted::AcceptedOutputContinuationSource,
        rustx_transcript::runtime::continuation::{
            OpenAiResponsesContinuation, ProviderContinuationState,
        },
    };
    let state = ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stored {
        previous_response_id: "accepted-response".into(),
    });
    input.invocation.compat.responses_storage =
        rustx_model::capabilities::ResponsesStorageMode::Stored;
    let output = MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new("accepted-output"),
        content: vec![AssistantContentBlock::Reasoning(ReasoningBlock {
            origin: input.invocation.replay_origin(),
            text: None,
            provider_state: Some(state.clone()),
        })],
    });
    input.continuation_source = Some(
        AcceptedOutputContinuationSource::from_accepted_output(
            RequestId::new("accepted-request"),
            &ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
            input.messages.semantic_fingerprint(),
            &output,
        )
        .unwrap(),
    );
    input.continuation = Some(state);
    input.messages.push(output.into());
    input.messages.push(request_user());
}

fn sample(seed: &ModelRequest, size: usize, scenario: &str, sample: i32) {
    let mut input = seed.clone();
    let messages = input.messages.to_vec();
    if scenario != "cold" {
        input.messages = messages.clone().into();
        select(&mut input);
        let _ = input.messages.semantic_fingerprint();
        let _ = estimate(&input);
        let _ = super::prepared(&input);
    }
    let end = input.messages.len();
    let _ = super::super::take_work();
    let _ = rustx_model::selected_input::take_hash_work();
    let _ = rustx_model::selected_input::take_preparation_visits();
    let _ = rustx_model::selected_input::take_prefix_work();
    let _ = rustx_model::selected_input::take_materialized_items();
    let _ = crate::tokens::take_accounted_bytes();
    let wall = Instant::now();
    let started = cpu();
    let scope = PreparationReads::new();
    match scenario {
        "cold" => input.messages = messages.into(),
        "retry" => {}
        "append" => append(&mut input, 1000, true, false),
        "continue" => continue_response(&mut input),
        "edit" => input.messages.replace(0, request_user()),
        "branch" => {
            input.messages = input.messages.range(0..end / 2);
            append(&mut input, 1000, true, false);
        }
        "compact" => {
            input.messages = input.messages.range(end - 8..end);
            input.messages.insert(0, request_user());
        }
        "model" => input.invocation.model = "another-model".to_owned(),
        "schema" => {
            std::sync::Arc::make_mut(&mut input.tools[0].input_schema)["required"] =
                serde_json::json!(["path"]);
        }
        _ => unreachable!(),
    }
    let mutated = wall.elapsed().as_nanos();
    select(&mut input);
    if scenario == "continue" {
        assert!(!input.reconcile_continuation().unwrap());
    }
    let semantic = input.messages.semantic_fingerprint();
    let frozen = wall.elapsed().as_nanos();
    let tokens = estimate(&input);
    let counted = wall.elapsed().as_nanos();
    let body = super::super::super::validation::prepare_request(input.clone(), input.protocol())
        .unwrap()
        .body;
    let elapsed = wall.elapsed().as_nanos();
    let cpu_ns = cpu() - started;
    drop(scope);
    let work = super::super::take_work();
    let (original, projected) = rustx_model::selected_input::take_hash_work();
    let visits = rustx_model::selected_input::take_preparation_visits();
    let (prefix_nodes, prefix_leaves) = rustx_model::selected_input::take_prefix_work();
    let materialized = rustx_model::selected_input::take_materialized_items();
    let accounted = crate::tokens::take_accounted_bytes();
    let mut cold = input.clone();
    cold.messages = input.messages.to_vec().into();
    assert_eq!(semantic, cold.messages.semantic_fingerprint());
    assert_eq!(tokens, estimate(&cold));
    assert_eq!(body.as_ref(), oracle(&cold));
    if scenario == "continue" {
        let wire: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(wire["previous_response_id"], "accepted-response");
    }
    if scenario == "append" {
        assert_eq!(work.encoded_items, 4);
        assert_eq!(work.catalog_bytes, 0);
    }
    println!(
        "preparation {}",
        serde_json::json!({
            "protocol":format!("{:?}",input.protocol()),"history_tokens":size,
            "sample":sample,"scenario":scenario,"tokens":tokens,"items":input.messages.len(),"wire_bytes":body.len(),
            "wall_ns":elapsed,"cpu_ns":cpu_ns,"select_ns":mutated,"freeze_hash_ns":frozen-mutated,
            "budget_ns":counted-frozen,"adapter_ns":elapsed-counted,"visits":visits,
            "prefix_nodes":prefix_nodes,"prefix_leaves":prefix_leaves,"materialized":materialized,
            "original_hash_bytes":original,"projected_hash_bytes":projected,"accounted_bytes":accounted,
            "admitted":work.admission_items,"correlated":work.correlation_items,
            "encoded_items":work.encoded_items,"encoded_bytes":work.encoded_bytes,"catalog_bytes":work.catalog_bytes
        })
    );
}

fn request_user() -> ModelInputMessage {
    rustx_session::sqlite::test_support::simple_request(
        ModelProtocol::OpenAiChatCompletions,
        "fixture",
        "changed context",
    )
    .messages[0]
        .clone()
}

#[test]
#[ignore = "manual request preparation measurement"]
fn measure_selected_input_preparation() {
    for protocol in [
        ModelProtocol::OpenAiChatCompletions,
        ModelProtocol::OpenAiResponses,
        ModelProtocol::AnthropicMessages,
    ] {
        for tokens in [10_000, 50_000, 100_000] {
            let seed = history(tokens, protocol);
            for i in -1..5 {
                if protocol == ModelProtocol::OpenAiResponses {
                    sample(&seed, tokens, "continue", i);
                }
                for scenario in [
                    "cold", "retry", "append", "edit", "branch", "compact", "model", "schema",
                ] {
                    sample(&seed, tokens, scenario, i);
                }
            }
        }
    }
}
