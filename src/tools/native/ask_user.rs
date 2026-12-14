use std::fmt::Write as _;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use crate::events::{
    AnswerSpecification, InteractionRequester, MultiChoiceSpecification, OptionSpecification,
    QuestionSpecification, QuestionnaireAnswer, QuestionnaireResponse, QuestionnaireSpecification,
    SingleChoiceSpecification, TextAnswerSpecification, normalize_questionnaire_response,
    validate_questionnaire,
};
use crate::runtime::interaction::QuestionnaireFacts;
use crate::runtime::{InteractionOutcome, InteractionResponse};
use crate::tools::deadline::ToolProgressCapability;
use crate::tools::executor::{ToolExecutionContext, ToolExecutionHandle, ToolExecutor};
use crate::tools::invocation::{ProgrammaticOutput, ProgrammaticResultContent};
use crate::tools::native::registration::{NativeToolRegistration, input_schema};
use crate::tools::native::support::{cancelled_result, failed_result, success_json};
use crate::tools::types::{
    ToolDefinition, ToolExecutionPolicy, ToolExecutionResult, ToolInvocation, ToolOrigin,
    ToolReplayPolicy,
};

/// The canonical model-facing name of the native questionnaire tool.
pub const ASK_USER_NAME: &str = crate::tools::executor::ASK_USER_TOOL_NAME;

/// Bounds the complete model-facing argument diagnostic, including its prefix.
const MAX_ARGUMENT_DIAGNOSTIC_BYTES: usize = 1024;

fn invalid_arguments(detail: impl std::fmt::Display) -> String {
    crate::tools::limits::bound_utf8_text(
        format!("invalid {ASK_USER_NAME} arguments: {detail}"),
        MAX_ARGUMENT_DIAGNOSTIC_BYTES,
    )
}

// Serde errors can embed authored string values or unknown keys. Retain only
// typed indexes and property names found in the tool's generated input schema.
fn malformed_arguments(path: &serde_path_to_error::Path) -> String {
    let schema = input_schema::<AskUserInput>();
    let mut field_schema = schema.as_ref();
    let mut field_path = String::new();
    for segment in path {
        match segment {
            serde_path_to_error::Segment::Map { key } => {
                let Some(property) = field_schema["properties"].get(key) else {
                    break;
                };
                if !field_path.is_empty() {
                    field_path.push('.');
                }
                field_path.push_str(key);
                field_schema = property;
            }
            serde_path_to_error::Segment::Seq { index } => {
                let Some(items) = field_schema.get("items") else {
                    break;
                };
                let _ = write!(field_path, "[{index}]");
                field_schema = items;
            }
            serde_path_to_error::Segment::Enum { .. } | serde_path_to_error::Segment::Unknown => {
                break;
            }
        }
    }
    if field_path.is_empty() {
        field_path.push('$');
    }
    invalid_arguments(format!(
        "{field_path} does not match the declared input shape. Use the declared JSON types, include required fields, omit unknown fields, and omit optional fields instead of null."
    ))
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AskUserInput {
    /// Questions to ask together before continuing.
    #[schemars(length(min = 1))]
    questions: Vec<AskUserQuestionInput>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AskUserQuestionInput {
    /// Unique question ID echoed in the answer.
    #[schemars(length(min = 1))]
    id: String,
    /// The question to show the user.
    #[schemars(length(min = 1))]
    question: String,
    /// Optional short heading.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    header: Option<String>,
    /// Optional choices with distinct labels. Omit for free text. Custom input is always available.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    options: Option<Vec<AskUserOptionInput>>,
    /// Allow multiple selections. Defaults to false.
    #[serde(default)]
    multi_select: bool,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AskUserOptionInput {
    /// Nonempty label unique within this question.
    #[schemars(length(min = 1))]
    label: String,
    /// Optional explanation of this choice.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    description: Option<String>,
}

fn non_null<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

impl AskUserInput {
    fn from_wire(arguments: &serde_json::Value) -> Result<Self, String> {
        let input: Self = serde_path_to_error::deserialize(arguments)
            .map_err(|error| malformed_arguments(error.path()))?;
        validate_questionnaire(&input.specification()).map_err(invalid_arguments)?;
        Ok(input)
    }

    fn normalize(arguments: &serde_json::Value) -> Result<serde_json::Value, String> {
        serde_json::to_value(Self::from_wire(arguments)?).map_err(|_| {
            invalid_arguments("$ could not be normalized. Follow the declared input schema.")
        })
    }

    fn specification(&self) -> QuestionnaireSpecification {
        QuestionnaireSpecification {
            questions: self
                .questions
                .iter()
                .enumerate()
                .map(|(index, question)| {
                    let options: Vec<_> = question
                        .options
                        .as_deref()
                        .unwrap_or_default()
                        .iter()
                        .map(|option| OptionSpecification {
                            label: option.label.clone(),
                            description: option.description.clone().unwrap_or_default(),
                            preview: None,
                        })
                        .collect();
                    let answer = if options.is_empty() {
                        AnswerSpecification::Text(TextAnswerSpecification::default())
                    } else if question.multi_select {
                        AnswerSpecification::MultiChoice(MultiChoiceSpecification {
                            min_selected: 0,
                            max_selected: u32::try_from(options.len()).unwrap_or(u32::MAX),
                            options,
                            allow_custom: true,
                        })
                    } else {
                        AnswerSpecification::SingleChoice(SingleChoiceSpecification {
                            options,
                            allow_custom: true,
                        })
                    };
                    QuestionSpecification {
                        id: Some(question.id.clone()),
                        question: question.question.clone(),
                        header: question
                            .header
                            .clone()
                            .filter(|header| !header.trim().is_empty())
                            .unwrap_or_else(|| format!("Question {}", index + 1)),
                        answer,
                    }
                })
                .collect(),
        }
    }
}

fn ask_user_requester() -> InteractionRequester {
    InteractionRequester {
        tool_id: crate::runtime::identity::ToolId::new("tool-ask-user"),
        tool_name: ASK_USER_NAME.to_owned(),
        origin: ToolOrigin::Builtin,
    }
}

#[must_use]
pub(super) fn registration() -> NativeToolRegistration {
    NativeToolRegistration::new(definition(), std::sync::Arc::new(AskUserExecutor))
        .with_normalizer(AskUserInput::normalize)
}

pub(super) fn definition() -> ToolDefinition {
    ToolDefinition {
        output_schema: Some(serde_json::json!({"type":"object","properties":{"answers":{"type":"array","items":{
            "type":"object","properties":{"id":{"type":"string"},"selected":{"type":"array","items":{"type":"string"}},"custom":{"type":"string"}},
            "required":["id","selected"]
        }}},"required":["answers"]}).into()),
        id: crate::runtime::identity::ToolId::new("tool-ask-user"),
        name: ASK_USER_NAME.to_owned(),
        description: "Ask the user for missing information or a choice and wait for their response. Use a unique id for each question. Omit options for free text. Answers contain id, selected labels and optional custom text. An empty selection without custom text means the user skipped the question. Do not treat a skip as approval or insist on asking again.".to_owned(),
        input_schema: input_schema::<AskUserInput>(),
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Builtin,
    }
}

struct AskUserExecutor;

impl ToolExecutor for AskUserExecutor {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                let Ok(input) = serde_json::from_value::<AskUserInput>(invocation.arguments) else {
                    return failed_result(
                        "ask_user_question received an invocation that was not preflight-normalized",
                    );
                };
                let specification = input.specification();
                if let Err(error) = validate_questionnaire(&specification) {
                    return failed_result(invalid_arguments(error));
                }
                let Some(requester) = context.questionnaire_requester() else {
                    return failed_result("ask_user_question interaction provider unavailable");
                };
                let outcome = requester
                    .request_questionnaire(QuestionnaireFacts {
                        invocation_id: invocation.id,
                        requester: ask_user_requester(),
                        questionnaire: specification.clone(),
                    })
                    .await;
                match outcome {
                    Ok(InteractionOutcome::DeadlineExpired { .. }) => {
                        crate::tools::invocation::terminal(
                            crate::tools::types::ToolExecutionStatus::TimedOut,
                        )
                    }
                    Ok(InteractionOutcome::Responded {
                        response: InteractionResponse::Questionnaire { response },
                    }) => {
                        questionnaire_result(&specification, &response, context.programmatic_output)
                    }
                    Ok(InteractionOutcome::Responded { .. }) => failed_result(
                        "ask_user_question received a mismatched interaction response",
                    ),
                    Ok(InteractionOutcome::Cancelled { reason }) => cancelled_result(reason),
                    Err(failure) if failure.is_unavailable() => {
                        failed_result("ask_user_question interaction provider unavailable")
                    }
                    Err(_) => failed_result("ask_user_question interaction control path failed"),
                }
            }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

#[derive(Serialize)]
struct Answer<'a> {
    id: &'a str,
    selected: Vec<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    custom: Option<String>,
}

fn questionnaire_result(
    specification: &QuestionnaireSpecification,
    response: &QuestionnaireResponse,
    output: Option<&ProgrammaticOutput>,
) -> ToolExecutionResult {
    let response = match normalize_questionnaire_response(specification, response) {
        Ok(response) => response,
        Err(error) => return failed_result(format!("invalid questionnaire response: {error}")),
    };
    let mut answers = Vec::with_capacity(specification.questions.len());
    for question in &specification.questions {
        let Some(id) = question.id.as_deref() else {
            return failed_result("ask_user_question requires a question ID");
        };
        answers.push(Answer {
            id,
            selected: Vec::new(),
            custom: None,
        });
    }
    if let QuestionnaireResponse::Submitted(submission) = response {
        for entry in submission.answers {
            let options = specification.questions[entry.question_index]
                .answer
                .options();
            let row = &mut answers[entry.question_index];
            match entry.answer {
                QuestionnaireAnswer::Option(choice) => {
                    row.selected.push(&options[choice.option_index].label);
                }
                QuestionnaireAnswer::Options(choices) => {
                    row.selected = choices
                        .option_indices
                        .into_iter()
                        .map(|index| options[index].label.as_str())
                        .collect();
                }
                QuestionnaireAnswer::Custom(custom) => row.custom = Some(custom.answer),
                QuestionnaireAnswer::Text(text) => row.custom = Some(text.value),
                _ => return failed_result("unexpected questionnaire answer kind"),
            }
        }
    }
    let value = serde_json::json!({"answers": answers});
    if let Some(output) = output {
        output.publish(
            None,
            ProgrammaticResultContent::Complete {
                structured_content: Some(value.clone()),
                content: Vec::new(),
            },
        );
    }
    success_json(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{
        CustomAnswer, OptionAnswer, OptionsAnswer, QuestionnaireAnswerEntry,
        QuestionnaireSubmission, TextAnswer,
    };
    use crate::runtime::identity::ToolId;
    use crate::tools::executor::{PreflightOutcome, ToolRegistry};
    use crate::tools::types::{ToolCall, ToolExecutionStatus, ToolResultContent};
    use serde_json::json;

    fn option(label: &str) -> serde_json::Value {
        serde_json::json!({
            "label": label,
            "description": format!("Trade-offs for {label}.")
        })
    }

    fn question(index: usize) -> serde_json::Value {
        serde_json::json!({
            "id": format!("choice-{index}"),
            "question": "Which direction?",
            "header": format!("Choice {index}"),
            "options": [option("First"), option("Second")]
        })
    }

    fn valid(count: usize) -> serde_json::Value {
        serde_json::json!({
            "questions": (0..count).map(question).collect::<Vec<_>>()
        })
    }

    fn registry() -> ToolRegistry {
        let mut registry = ToolRegistry::new();
        let registration = registration();
        registry
            .register_with_argument_normalizer(
                registration.definition,
                registration.executor,
                registration.normalizer,
            )
            .expect("ask_user_question registration");
        registry
    }

    fn preflight(registry: &ToolRegistry, arguments: serde_json::Value) -> bool {
        matches!(
            registry.preflight(&ToolCall {
                id: crate::runtime::identity::ToolCallId::new("ask-user-test"),
                tool_id: ToolId::new("tool-ask-user"),
                name: ASK_USER_NAME.to_owned(),
                arguments,
                arguments_error: None,
            }),
            Ok(PreflightOutcome::Ready(_))
        )
    }

    #[test]
    fn compiled_schema_matches_current_contract() {
        let definition = definition();
        assert_eq!(definition.name, "ask_user_question");
        let snapshot: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/ask_user/schema-after.json"
        ))
        .unwrap();
        assert_eq!(*definition.input_schema, snapshot);
        assert_eq!(
            registry().definitions()[0].input_schema,
            definition.input_schema
        );
        jsonschema::validator_for(&snapshot).expect("valid questionnaire schema");
    }

    #[test]
    fn preflight_accepts_free_text_repeated_prompts_and_optional_choice_details() {
        let registry = registry();
        assert!(preflight(&registry, valid(5)));
        let arguments = json!({"questions": [
            {"id": "one", "question": "Which?"},
            {"id": "two", "question": "Which?", "options": [{"label": "Other"}]}
        ]});
        assert!(preflight(&registry, arguments.clone()));
        let specification = AskUserInput::from_wire(&arguments).unwrap().specification();
        assert!(matches!(
            &specification.questions[0].answer,
            AnswerSpecification::Text(_)
        ));
        assert!(
            matches!(&specification.questions[1].answer, AnswerSpecification::SingleChoice(single) if single.allow_custom && single.options[0].description.is_empty())
        );
        assert_eq!(specification.questions[1].id.as_deref(), Some("two"));
        let requester = ask_user_requester();
        assert_eq!(requester.origin, ToolOrigin::Builtin);
        assert_eq!(requester.tool_name, ASK_USER_NAME);
        assert!(requester.validate().is_ok());
    }

    #[test]
    fn malformed_stringified_values_are_rejected_without_coercion() {
        let mut malformed = valid(1);
        malformed["questions"][0]["multi_select"] = serde_json::json!("true");
        malformed["questions"][0]["options"] = serde_json::json!(
            "[{\"label\":\"First\",\"description\":\"one\"},{\"label\":\"Second\",\"description\":\"two\"}]"
        );
        assert!(!preflight(&registry(), malformed.clone()));
        assert!(AskUserInput::from_wire(&malformed).is_err());

        let reported_shape = serde_json::json!({
            "allow_free_text": "true",
            "choices": "[\"Swiss style\", \"Electronic magazine style\"]",
            "prompt": "Which visual style should I use?"
        });
        assert!(!preflight(&registry(), reported_shape.clone()));
        assert!(AskUserInput::from_wire(&reported_shape).is_err());
    }

    #[test]
    fn answers_preserve_question_order_ids_and_skips() {
        let mut arguments = valid(6);
        arguments["questions"][0] = json!({"id":"text", "question":"What else?"});
        arguments["questions"][5] = json!({"id":"empty", "question":"Anything else?"});
        arguments["questions"][3]["multi_select"] = true.into();
        let spec = AskUserInput::from_wire(&arguments).unwrap().specification();
        let response = QuestionnaireResponse::Submitted(QuestionnaireSubmission {
            answers: vec![
                QuestionnaireAnswerEntry {
                    question_index: 3,
                    answer: QuestionnaireAnswer::Options(OptionsAnswer {
                        option_indices: vec![1, 0],
                    }),
                },
                QuestionnaireAnswerEntry {
                    question_index: 2,
                    answer: QuestionnaireAnswer::Custom(CustomAnswer {
                        answer: "Neither".into(),
                    }),
                },
                QuestionnaireAnswerEntry {
                    question_index: 0,
                    answer: QuestionnaireAnswer::Text(TextAnswer {
                        value: "Free text".into(),
                    }),
                },
                QuestionnaireAnswerEntry {
                    question_index: 4,
                    answer: QuestionnaireAnswer::Option(OptionAnswer { option_index: 1 }),
                },
                QuestionnaireAnswerEntry {
                    question_index: 5,
                    answer: QuestionnaireAnswer::Text(TextAnswer {
                        value: String::new(),
                    }),
                },
            ],
        });
        let result = questionnaire_result(&spec, &response, None);
        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_eq!(
            result.content,
            vec![ToolResultContent::Json {
                value: json!({"answers":[
                    {"id":"text", "selected":[], "custom":"Free text"},
                    {"id":"choice-1", "selected":[]},
                    {"id":"choice-2", "selected":[], "custom":"Neither"},
                    {"id":"choice-3", "selected":["First", "Second"]},
                    {"id":"choice-4", "selected":["Second"]},
                    {"id":"empty", "selected":[], "custom":""}
                ]})
            }]
        );
    }

    #[test]
    fn decline_and_explicit_empty_submission_skip_all_questions() {
        let spec = AskUserInput::from_wire(&valid(2)).unwrap().specification();
        for response in [
            QuestionnaireResponse::Declined,
            QuestionnaireResponse::Submitted(QuestionnaireSubmission { answers: vec![] }),
        ] {
            let result = questionnaire_result(&spec, &response, None);
            assert_eq!(result.status, ToolExecutionStatus::Success);
            assert_eq!(
                result.content,
                vec![ToolResultContent::Json {
                    value: json!({"answers":[
                        {"id":"choice-0", "selected":[]}, {"id":"choice-1", "selected":[]}
                    ]})
                }]
            );
        }
    }

    #[test]
    fn single_selection_rejects_multiple_values() {
        let spec = AskUserInput::from_wire(&valid(1)).unwrap().specification();
        let response = QuestionnaireResponse::Submitted(QuestionnaireSubmission {
            answers: vec![QuestionnaireAnswerEntry {
                question_index: 0,
                answer: QuestionnaireAnswer::Options(OptionsAnswer {
                    option_indices: vec![0, 1],
                }),
            }],
        });
        assert!(matches!(
            questionnaire_result(&spec, &response, None).status,
            ToolExecutionStatus::Failed { .. }
        ));
    }

    #[test]
    fn invalid_questions_and_legacy_fields_are_rejected_before_publication() {
        let registry = registry();
        for invalid in [
            valid(0),
            json!({"questions":[{"question":"Missing id?"}]}),
            json!({"questions":[{"id":"q", "question":"Choose?", "options":[{"label":"A", "preview":"old"}]}]}),
            json!({"questions":[{"id":"q", "question":"Choose?", "timeout":30}]}),
            json!({"questions":[{"id":"q", "question":"Choose?", "options":[{"label":"a"},{"label":"a"}]}]}),
        ] {
            assert!(!preflight(&registry, invalid));
        }
        let mut repeated = valid(3);
        repeated["questions"][2]["id"] = "choice-0".into();
        let error = AskUserInput::from_wire(&repeated).unwrap_err();
        assert!(error.contains("questions[2].id duplicates questions[0].id"));
        assert!(!error.contains("choice-0"));
        assert!(!preflight(&registry, repeated));
        for path in [
            "/questions/0/id",
            "/questions/0/question",
            "/questions/0/options/0/label",
        ] {
            let mut arguments = valid(1);
            *arguments.pointer_mut(path).unwrap() = " \t\n\u{3000}".into();
            assert!(!preflight(&registry, arguments));
        }
    }

    #[test]
    fn malformed_argument_diagnostics_keep_safe_paths_without_authored_values() {
        let registry = registry();
        let private_value = "秘密字段-private-model-value".repeat(1024);
        for (path, expected) in [
            ("/questions", "questions"),
            ("/questions/0", "questions[0]"),
            ("/questions/0/id", "questions[0].id"),
            ("/questions/0/question", "questions[0].question"),
            ("/questions/0/header", "questions[0].header"),
            ("/questions/0/options", "questions[0].options"),
            ("/questions/0/options/0", "questions[0].options[0]"),
            (
                "/questions/0/options/0/label",
                "questions[0].options[0].label",
            ),
            (
                "/questions/0/options/0/description",
                "questions[0].options[0].description",
            ),
            ("/questions/0/multi_select", "questions[0].multi_select"),
        ] {
            let mut arguments = valid(1);
            arguments["questions"][0]["multi_select"] = false.into();
            let original = arguments.pointer_mut(path).unwrap();
            *original = if original.is_string() {
                serde_json::json!({"private-key": private_value})
            } else {
                private_value.clone().into()
            };
            let error = AskUserInput::from_wire(&arguments).unwrap_err();
            assert!(error.contains(expected), "{path}: {error}");
            assert!(error.contains("Use the declared JSON types"));
            assert!(!error.contains("private"));
            assert!(!error.contains("秘密字段"));
            assert!(error.len() <= MAX_ARGUMENT_DIAGNOSTIC_BYTES);
            assert!(std::str::from_utf8(error.as_bytes()).is_ok());
            assert_eq!(error, AskUserInput::from_wire(&arguments).unwrap_err());
            assert!(!preflight(&registry, arguments));
        }

        for (container, expected) in [
            ("", "$"),
            ("/questions/0", "questions[0]"),
            ("/questions/0/options/0", "questions[0].options[0]"),
        ] {
            let mut arguments = valid(1);
            arguments
                .pointer_mut(container)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert(private_value.clone(), private_value.clone().into());
            let error = AskUserInput::from_wire(&arguments).unwrap_err();
            assert!(error.contains(expected), "{container}: {error}");
            assert!(error.contains("omit unknown fields"));
            assert!(!error.contains("private"));
            assert!(!error.contains("秘密字段"));
            assert!(error.len() <= MAX_ARGUMENT_DIAGNOSTIC_BYTES);
            assert_eq!(error, AskUserInput::from_wire(&arguments).unwrap_err());
            assert!(!preflight(&registry, arguments));
        }
    }

    #[test]
    fn unknown_field_rejection_is_bounded_without_echoing_the_private_key() {
        let mut arguments = valid(1);
        let private_key = "private-key-秘密字段".repeat(1024);
        arguments
            .as_object_mut()
            .unwrap()
            .insert(private_key.clone(), true.into());
        let outcome = registry()
            .preflight(&ToolCall {
                id: crate::runtime::identity::ToolCallId::new("unknown-field"),
                tool_id: ToolId::new("tool-ask-user"),
                name: ASK_USER_NAME.to_owned(),
                arguments,
                arguments_error: None,
            })
            .unwrap();
        let PreflightOutcome::Rejected { error, .. } = outcome else {
            panic!("unknown fields must be rejected before native execution");
        };
        assert!(error.contains('$'));
        assert!(error.contains("omit unknown fields"));
        assert!(!error.contains(&private_key));
        assert!(!error.contains("private-key"));
        assert!(!error.contains("秘密字段"));
        assert!(error.len() <= MAX_ARGUMENT_DIAGNOSTIC_BYTES);
        assert!(std::str::from_utf8(error.as_bytes()).is_ok());
    }

    #[test]
    fn missing_fields_and_null_options_have_safe_actionable_diagnostics() {
        for container in ["", "/questions/0", "/questions/0/options/0"] {
            let mut arguments = valid(1);
            *arguments.pointer_mut(container).unwrap() = serde_json::json!({});
            let error = AskUserInput::from_wire(&arguments).unwrap_err();
            assert!(error.contains("include required fields"));
            assert!(error.len() <= MAX_ARGUMENT_DIAGNOSTIC_BYTES);
        }
        let mut arguments = valid(1);
        arguments["questions"][0]["options"] = serde_json::Value::Null;
        let error = AskUserInput::from_wire(&arguments).unwrap_err();
        assert!(error.contains("questions[0].options"));
        assert!(error.contains("omit optional fields instead of null"));
    }

    #[test]
    fn argument_diagnostic_bound_counts_bytes_without_splitting_utf8() {
        for text in ["a".repeat(2048), "修正".repeat(1024)] {
            let error = invalid_arguments(&text);
            assert!(error.starts_with("invalid ask_user_question arguments: "));
            assert!(error.len() <= MAX_ARGUMENT_DIAGNOSTIC_BYTES);
            assert!(error.len() >= MAX_ARGUMENT_DIAGNOSTIC_BYTES - 3);
            assert!(std::str::from_utf8(error.as_bytes()).is_ok());
            assert_eq!(error, invalid_arguments(&text));
        }
    }
}
