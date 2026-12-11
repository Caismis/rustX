//! Allowlisted fields for the lazy frozen request inspection reader.
pub const REQUEST_FIELD_COUNT: u64 = 27;
use super::types::{TraceInputContinuation, TraceInputHeader, TraceResponseSchema};
use super::{TraceRequestDetail, TraceRequestPredecessor, TraceText};
use crate::model::snapshot::RequestSnapshot;

impl From<&RequestSnapshot> for TraceInputHeader {
    fn from(snapshot: &RequestSnapshot) -> Self {
        Self {
            response_schema: snapshot.response_schema.as_ref().map(|prepared| {
                TraceResponseSchema {
                    name: prepared.name().into(),
                    schema: prepared.schema().clone(),
                    max_output_bytes: prepared.schema.max_output_bytes(),
                    strategy: prepared.strategy.clone(),
                }
            }),
            continuation: snapshot
                .continuation
                .as_ref()
                .map(|_| TraceInputContinuation {
                    source_request_id: snapshot
                        .continuation_source
                        .as_ref()
                        .map(|source| source.request_id.clone()),
                }),
        }
    }
}
/// This positive allowlist is shared with Trace display semantics. Provider
/// continuation, private configuration and nonallowlisted request options
/// never acquire a public read index.
pub struct RequestInspection<'a, M> {
    pub snapshot: &'a RequestSnapshot,
    pub messages: M,
    capture: Capture,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Capture {
    Complete,
    Prefix,
    Stable,
    Binding,
    StablePrefix,
}
impl<M> schemars::JsonSchema for RequestInspection<'_, M> {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        TraceRequestDetail::schema_name()
    }
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        TraceRequestDetail::json_schema(generator)
    }
}
impl<M: serde::Serialize> serde::Serialize for RequestInspection<'_, M> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct as _;
        let snapshot = self.snapshot;
        let options = Options(snapshot);
        let mut value = serializer.serialize_struct(
            "TraceRequestDetail",
            if matches!(self.capture, Capture::Prefix | Capture::StablePrefix) {
                6
            } else {
                usize::try_from(REQUEST_FIELD_COUNT).expect("finite request field count")
            },
        )?;
        // One allowlist and field order for the complete source, its changing
        // prefix, and the stable prototype. Null placeholders retain the exact
        // top-level ordinals without encoding any request-specific values.
        macro_rules! prefix_field {
            ($name:literal, $field:expr) => {
                if matches!(
                    self.capture,
                    Capture::Stable | Capture::StablePrefix | Capture::Binding
                ) {
                    value.serialize_field($name, &None::<u8>)?;
                } else {
                    value.serialize_field($name, $field)?;
                }
            };
        }
        prefix_field!("contributions", &Contributions(snapshot));
        prefix_field!("request_id", &snapshot.request_id);
        prefix_field!("attempt_id", &snapshot.identity.attempt_id);
        prefix_field!("step_id", &snapshot.identity.turn);
        prefix_field!("retry_number", &snapshot.identity.retry_number);
        prefix_field!("assistant_message_id", &snapshot.provisional_message_id);
        if matches!(self.capture, Capture::Prefix | Capture::StablePrefix) {
            return value.end();
        }
        value.serialize_field("model", &snapshot.invocation.model)?;
        value.serialize_field(
            "protocol",
            super::request::protocol_label(snapshot.invocation.protocol),
        )?;
        value.serialize_field("max_output_tokens", &snapshot.invocation.max_output_tokens)?;
        value.serialize_field("context_window_tokens", &snapshot.context_window_tokens)?;
        value.serialize_field(
            "profile",
            &snapshot
                .profile
                .as_ref()
                .map(rustx_types::model::catalog::ModelProfileId::as_str),
        )?;
        value.serialize_field("options", &options)?;
        value.serialize_field(
            "omitted_option_count",
            &(snapshot.invocation.request_params.len() - options.count()),
        )?;
        value.serialize_field(
            "effective_system_prompt",
            &(self.capture != Capture::Binding).then_some(BorrowedText {
                text: &snapshot.effective_system_prompt,
                truncated: false,
            }),
        )?;
        value.serialize_field("predecessor", &TraceRequestPredecessor::NotApplicable)?;
        value.serialize_field("previous_system_prompt", &None::<TraceText>)?;
        value.serialize_field("messages", &self.messages)?;
        value.serialize_field("messages_truncated", &false)?;
        value.serialize_field(
            "tools",
            &(self.capture != Capture::Binding).then_some(Tools(snapshot)),
        )?;
        value.serialize_field("tools_truncated", &false)?;
        value.serialize_field("usage", &None::<rustx_types::model::types::ModelUsage>)?;
        value.serialize_field("failure", &None::<super::TraceRequestFailure>)?;
        value.serialize_field("generation", &None::<super::TraceGeneration>)?;
        value.serialize_field("provider_id", &snapshot.provider_id)?;
        value.serialize_field("max_retries", &snapshot.max_retries)?;
        value.serialize_field("retry_delay_ms", &snapshot.retry_delay_ms)?;
        value.serialize_field("input_header", &TraceInputHeader::from(snapshot))?;
        value.end()
    }
}
#[derive(serde::Serialize, schemars::JsonSchema)]
struct BorrowedText<'a> {
    text: &'a str,
    truncated: bool,
}
#[derive(serde::Serialize)]
struct BorrowedJson<'a> {
    value: &'a serde_json::Value,
    truncated: bool,
}
struct Options<'a>(&'a RequestSnapshot);
impl Options<'_> {
    fn count(&self) -> usize {
        self.0
            .invocation
            .request_params
            .keys()
            .filter(|name| {
                rustx_types::model::inspection::REQUEST_OPTION_ALLOWLIST.contains(&name.as_str())
            })
            .count()
    }
}
impl serde::Serialize for Options<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq as _;
        #[derive(serde::Serialize)]
        struct OptionView<'a> {
            name: &'a str,
            value: BorrowedJson<'a>,
        }
        let mut sequence = s.serialize_seq(Some(self.count()))?;
        for (name, value) in &self.0.invocation.request_params {
            if rustx_types::model::inspection::REQUEST_OPTION_ALLOWLIST.contains(&name.as_str()) {
                sequence.serialize_element(&OptionView {
                    name,
                    value: BorrowedJson {
                        value,
                        truncated: false,
                    },
                })?;
            }
        }
        sequence.end()
    }
}
struct Tools<'a>(&'a RequestSnapshot);
impl serde::Serialize for Tools<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq as _;
        #[derive(serde::Serialize)]
        struct ToolView<'a> {
            tool_id: &'a rustx_types::runtime::identity::ToolId,
            name: &'a str,
            description: BorrowedText<'a>,
            input_schema: BorrowedJson<'a>,
        }
        let mut sequence = s.serialize_seq(Some(self.0.tool_definitions.len()))?;
        for tool in &self.0.tool_definitions {
            sequence.serialize_element(&ToolView {
                tool_id: &tool.id,
                name: &tool.name,
                description: BorrowedText {
                    text: &tool.description,
                    truncated: false,
                },
                input_schema: BorrowedJson {
                    value: &tool.input_schema,
                    truncated: false,
                },
            })?;
        }
        sequence.end()
    }
}
struct Contributions<'a>(&'a RequestSnapshot);
impl serde::Serialize for Contributions<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{Error as _, SerializeSeq as _};
        #[derive(serde::Serialize)]
        struct ContributionView<'a> {
            message_id: &'a rustx_types::runtime::identity::MessageId,
            producer: &'a rustx_types::runtime::identity::ContextContributorIdentity,
            metadata: &'a rustx_types::message::types::ContextKind,
            presentation: Option<crate::observation::trace::TraceContributionPresentation>,
        }
        let mut sequence = s.serialize_seq(Some(self.0.contributions.len()))?;
        for record in &self.0.contributions {
            let presentation = match &record.presentation {
                Some(
                    rustx_types::context::contribution::ContributionPresentation::AgentStatus(
                        status,
                    ),
                ) => Some(
                    crate::observation::trace::TraceContributionPresentation::AgentStatus(
                        crate::observation::status::prepared_status(
                            &self.0.identity.attempt_id,
                            self.0
                                .identity
                                .turn
                                .as_str()
                                .parse()
                                .map_err(S::Error::custom)?,
                            &record.message_id,
                            &record.opportunities,
                            record.post_tool_batch_anchor,
                            status,
                            None,
                        ),
                    ),
                ),
                None => None,
            };
            sequence.serialize_element(&ContributionView {
                message_id: &record.message_id,
                producer: &record.producer,
                metadata: &record.metadata,
                presentation,
            })?;
        }
        sequence.end()
    }
}
pub fn request_detail<M>(snapshot: &RequestSnapshot, messages: M) -> RequestInspection<'_, M> {
    RequestInspection {
        snapshot,
        messages,
        capture: Capture::Complete,
    }
}

/// The closing brace is omitted when composing the captured prefix with a suffix.
#[must_use]
pub fn request_prefix(snapshot: &RequestSnapshot) -> RequestInspection<'_, [u8; 0]> {
    RequestInspection {
        snapshot,
        messages: [],
        capture: Capture::Prefix,
    }
}
/// The fixed placeholder prefix used to verify persisted suffix geometry.
#[must_use]
pub fn request_stable_prefix(snapshot: &RequestSnapshot) -> RequestInspection<'_, [u8; 0]> {
    RequestInspection {
        snapshot,
        messages: [],
        capture: Capture::StablePrefix,
    }
}
/// Stable scalar source with the same field ordinals and schema as the full source.
#[must_use]
pub fn request_stable(snapshot: &RequestSnapshot) -> RequestInspection<'_, [u8; 0]> {
    RequestInspection {
        snapshot,
        messages: [],
        capture: Capture::Stable,
    }
}

/// The independently frozen native configuration already binds the prompt and
/// tools. The remaining allowlisted scalar fields complete a sharing key; this
/// representation is never a public Source and never contains configuration bodies.
#[must_use]
pub fn request_stable_binding(snapshot: &RequestSnapshot) -> RequestInspection<'_, [u8; 0]> {
    RequestInspection {
        snapshot,
        messages: [],
        capture: Capture::Binding,
    }
}

#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct BorrowedFailure<'a> {
    kind: &'a rustx_types::model::error::ModelErrorKind,
    message: BorrowedText<'a>,
}
impl BorrowedFailure<'_> {
    #[must_use]
    pub fn message(&self) -> &str {
        self.message.text
    }
    #[must_use]
    pub fn header(&self) -> super::TraceRequestFailure {
        super::TraceRequestFailure {
            kind: self.kind.clone(),
            message: TraceText {
                text: self.message.text.chars().take(256).collect(),
                truncated: self.message.text.chars().nth(256).is_some(),
            },
        }
    }
}
#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct RequestOutcomeSource<'a> {
    pub usage: &'a Option<rustx_types::model::types::ModelUsage>,
    pub failure: Option<BorrowedFailure<'a>>,
    pub generation: Option<super::TraceGeneration>,
}
#[must_use]
pub fn request_outcome(
    event: &rustx_types::events::types::RuntimeEvent,
) -> Option<RequestOutcomeSource<'_>> {
    use rustx_types::events::types::RuntimeEvent;
    if event.is_auxiliary_model_request()
        || matches!(
            event,
            RuntimeEvent::AuxiliaryCallStarted { .. } | RuntimeEvent::AuxiliaryCallSettled { .. }
        )
    {
        return None;
    }
    let (usage, generation, failure) = match event {
        RuntimeEvent::ModelRequestCompleted {
            usage, generation, ..
        } => (usage, generation, None),
        RuntimeEvent::ModelRequestFailed {
            usage,
            generation,
            error,
            ..
        } => (
            usage,
            generation,
            Some(BorrowedFailure {
                kind: &error.kind,
                message: BorrowedText {
                    text: &error.message,
                    truncated: false,
                },
            }),
        ),
        _ => return None,
    };
    Some(RequestOutcomeSource {
        usage,
        failure,
        generation: generation
            .map(|value| super::generation::generation_metrics(value, usage.as_ref())),
    })
}
