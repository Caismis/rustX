//! Canonical TOML model catalog authoring. Provider-native request parameters
//! cross exactly one JSON-string source boundary
//! ([`AuthoredRequestParams`]); provider translation remains adapter-owned.
use super::ModelProtocol;
use super::catalog::{
    ChatMaxTokensField, ChatReasoningReplay, ChatStreamUsage, ChatToolProtocol, CredentialSource,
    Modality, ModelCapabilities, ModelCatalogDocument, ModelDocument, ModelProfileDocument,
    ModelProfileId, ProviderDocument, ResponsesStorageMode,
};
use crate::toml_authoring::AuthoredRequestParams;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub providers: BTreeMap<String, Provider>,
    pub models: BTreeMap<String, Model>,
}
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    /// Display label. The Provider's map key remains its identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 100))]
    pub display_name: Option<String>,
    /// Hide this entry from new model choices. Existing selections stay resolvable.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// Presentation-only `LobeHub` icon slug. Never participates in model resolution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub protocol: ModelProtocol,
    pub base_url: String,
    /// A literal credential or an explicit $`ENV_VAR` reference. Never inferred.
    pub api_key: CredentialSource,
}
/// One authored Model. A Model declares either model-level `request_params`
/// or a nonempty `profiles` collection with a `default_profile`, never both.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Model {
    /// Hide this entry from new model choices. Existing selections stay resolvable.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    pub provider: String,
    pub id: String,
    pub context_window: u64,
    /// The hard maximum output budget of every invocation of this Model.
    pub max_output_tokens: u32,
    pub capabilities: Capabilities,
    /// Native request parameters of a Model without profiles. Presence is
    /// retained: a Model with profiles must not declare it, even as `{}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_params: Option<AuthoredRequestParams>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_profile: Option<ModelProfileId>,
    /// Optional complete Profile order, from lower to higher declared reasoning strength.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_profile_order: Option<Vec<ModelProfileId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profiles: Option<BTreeMap<ModelProfileId, Profile>>,
    #[serde(default, skip_serializing_if = "Compat::is_empty")]
    pub compat: Compat,
}
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    /// Per-request limits for this provider and model, after PNG conversion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_budget: Option<super::images::ImageRequestBudget>,
    pub input_modalities: BTreeSet<Modality>,
    pub output_modalities: BTreeSet<Modality>,
    /// Verified native JSON Schema enforcement; never inferred from a model name.
    #[serde(default)]
    pub json_schema_output: bool,
}
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Compat {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_max_tokens_field: Option<ChatMaxTokensField>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_stream_usage: Option<ChatStreamUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_reasoning_replay: Option<ChatReasoningReplay>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_tool_protocol: Option<ChatToolProtocol>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub responses_storage: Option<ResponsesStorageMode>,
}
impl Compat {
    fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}
/// One authored Model Profile: a complete, independent invocation preset.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Default output budget; at most the Model's `max_output_tokens`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    // The complete native request parameters of this profile.
    #[serde(default)]
    pub request_params: AuthoredRequestParams,
}
impl From<Catalog> for ModelCatalogDocument {
    fn from(value: Catalog) -> Self {
        Self {
            providers: value
                .providers
                .into_iter()
                .map(|(id, p)| {
                    (
                        id,
                        ProviderDocument {
                            protocol: p.protocol,
                            base_url: p.base_url,
                            api_key: p.api_key,
                        },
                    )
                })
                .collect(),
            models: value
                .models
                .into_iter()
                .map(|(name, model)| (name, model.into()))
                .collect(),
        }
    }
}
impl From<Model> for ModelDocument {
    fn from(value: Model) -> Self {
        Self {
            provider: value.provider,
            id: value.id,
            context_window: value.context_window,
            max_output_tokens: value.max_output_tokens,
            capabilities: ModelCapabilities {
                input_modalities: value.capabilities.input_modalities,
                output_modalities: value.capabilities.output_modalities,
                image_budget: value.capabilities.image_budget,
                json_schema_output: value.capabilities.json_schema_output,
            },
            request_params: value.request_params.map(|params| params.0),
            default_profile: value.default_profile,
            reasoning_profile_order: value.reasoning_profile_order,
            profiles: value.profiles.map(|profiles| {
                profiles
                    .into_iter()
                    .map(|(id, p)| {
                        (
                            id,
                            ModelProfileDocument {
                                max_output_tokens: p.max_output_tokens,
                                request_params: p.request_params.0,
                            },
                        )
                    })
                    .collect()
            }),
            compat: value.compat.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::catalog::{
        MapCredentialEnvironment, ModelCatalog, ModelCatalogError, ModelRef,
    };
    use crate::model::invocation::{ModelBindingRegistry, ModelSelection};
    use crate::model::session::{
        AuxiliaryModelPolicy, AuxiliaryProfileSelection, SessionModelConfig, SessionModelState,
    };
    use serde_json::json;

    const CATALOG: &str = r#"
[providers.p]
protocol = "openai_chat_completions"
base_url = "https://example.invalid/v1"
api_key = "$NOT_CAPTURED"

[models."p/plain"]
provider = "p"
id = "plain"
context_window = 128000
max_output_tokens = 4096
request_params = '{"future":{"nested":[1,"text",{"new":true},null]},"temperature":0.1}'
[models."p/plain".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]

[models."p/m"]
provider = "p"
id = "m"
context_window = 128000
max_output_tokens = 4096
default_profile = "balanced"
[models."p/m".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
[models."p/m".profiles.fast]
max_output_tokens = 1024
request_params = '{"reasoning_effort":"low"}'
[models."p/m".profiles.balanced]
request_params = '''
{
  "reasoning_effort": "medium",
  "vendor": [false, {"enabled": null}]
}
'''
[models."p/m".profiles.off]
request_params = '{"thinking":{"type":"disabled"}}'
"#;
    const PLAIN_PARAMS: &str = r#"request_params = '{"future":{"nested":[1,"text",{"new":true},null]},"temperature":0.1}'"#;

    fn registry(catalog: &ModelCatalog) -> ModelBindingRegistry {
        ModelBindingRegistry::new(
            catalog
                .resolve(&MapCredentialEnvironment::new([(
                    "NOT_CAPTURED".into(),
                    "test".into(),
                )]))
                .unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn json_string_params_resolve_to_independent_profiles_and_opaque_values() {
        let catalog = ModelCatalog::from_toml_slice(CATALOG.as_bytes()).unwrap();
        let plain = catalog.model(&ModelRef::parse("p/plain").unwrap()).unwrap();
        assert_eq!(
            plain.request_params["future"]["nested"][3],
            serde_json::Value::Null
        );
        assert!(plain.profiles.is_empty() && plain.default_profile.is_none());
        let model = catalog.model(&ModelRef::parse("p/m").unwrap()).unwrap();
        assert!(model.request_params.is_empty());
        assert_eq!(
            model.profiles[&ModelProfileId::new("balanced")].request_params["vendor"][1]["enabled"],
            serde_json::Value::Null
        );
        let registry = registry(&catalog);
        let mut selection = ModelSelection::of(ModelRef::parse("p/m").unwrap());
        // The default profile applies; its budget defaults to the hard maximum.
        let invocation = registry.resolve(&selection).unwrap();
        assert_eq!(invocation.profile().unwrap().as_str(), "balanced");
        assert_eq!(invocation.max_output_tokens(), 4096);
        assert_eq!(
            serde_json::Value::Object(invocation.request_params().clone()),
            json!({"reasoning_effort":"medium","vendor":[false,{"enabled":null}]})
        );
        // An explicit profile is a complete preset with its own budget default.
        selection.profile = Some(ModelProfileId::new("fast"));
        selection.request_params =
            serde_json::from_value(json!({"future":{"replacement":[null]}})).unwrap();
        let invocation = registry.resolve(&selection).unwrap();
        assert_eq!(invocation.max_output_tokens(), 1024);
        assert_eq!(
            serde_json::Value::Object(invocation.request_params().clone()),
            json!({"reasoning_effort":"low","future":{"replacement":[null]}})
        );
        // An explicit budget replaces the profile default.
        selection.max_output_tokens = Some(4000);
        assert_eq!(
            registry.resolve(&selection).unwrap().max_output_tokens(),
            4000
        );
        selection.profile = Some(ModelProfileId::new("off"));
        assert_eq!(
            registry.resolve(&selection).unwrap().request_params()["thinking"],
            json!({"type":"disabled"})
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one serialization and execution-isolation matrix
    fn reasoning_order_round_trips_without_changing_selection_or_frozen_authority() {
        let mut baseline = None;
        for order in [
            None,
            Some(["off", "fast", "balanced"]),
            Some(["balanced", "off", "fast"]),
        ] {
            let text = match order {
                None => CATALOG.to_owned(),
                Some(order) => {
                    let declaration = format!(
                        "default_profile = \"balanced\"\nreasoning_profile_order = {order:?}"
                    );
                    CATALOG.replace("default_profile = \"balanced\"", &declaration)
                }
            };
            let authored: Catalog = crate::toml_authoring::parse(text.as_bytes()).unwrap();
            let written = crate::toml_authoring::write(&authored).unwrap();
            assert_eq!(written.contains("reasoning_profile_order"), order.is_some());
            let catalog = ModelCatalog::from_toml_slice(written.as_bytes()).unwrap();
            let ids = order.map(|ids| ids.map(ModelProfileId::new).to_vec());
            assert_eq!(catalog.view().models[0].reasoning_profile_order, ids);
            let document: ModelCatalogDocument = authored.clone().into();
            let json = serde_json::to_value(&document).unwrap();
            assert_eq!(
                json["models"]["p/m"].get("reasoningProfileOrder").is_some(),
                order.is_some()
            );
            assert_eq!(
                ModelCatalog::from_document(serde_json::from_value(json).unwrap()).unwrap(),
                catalog
            );
            assert_eq!(
                serde_json::from_value::<Catalog>(serde_json::to_value(&authored).unwrap())
                    .unwrap(),
                authored
            );
            let bindings = registry(&catalog);
            let mut invocations = Vec::new();
            for primary in [None, Some("off"), Some("fast")] {
                for auxiliary in [None, Some(None), Some(Some("off"))] {
                    let mut config = SessionModelConfig::of(ModelRef::parse("p/m").unwrap());
                    config.profile = primary.map(ModelProfileId::new);
                    // ModelDefault keeps this matrix order-independent; Lowest
                    // resolution against reasoning_profile_order is covered elsewhere.
                    config.auxiliary = match auxiliary {
                        None => AuxiliaryModelPolicy::Session {
                            profile: AuxiliaryProfileSelection::ModelDefault,
                            request_params: serde_json::Map::new(),
                            max_output_tokens: None,
                        },
                        Some(profile) => AuxiliaryModelPolicy::Explicit {
                            model: config.model.clone(),
                            profile: match profile {
                                None => AuxiliaryProfileSelection::ModelDefault,
                                Some(id) => AuxiliaryProfileSelection::Explicit {
                                    id: ModelProfileId::new(id),
                                },
                            },
                            request_params: serde_json::Map::new(),
                            max_output_tokens: None,
                        },
                    };
                    let state = SessionModelState::new(bindings.clone(), config).unwrap();
                    let attempt = state.snapshot().unwrap();
                    let admitted = serde_json::to_value(attempt.view()).unwrap();
                    invocations.push(admitted.clone());
                    for invocation in [
                        state.title_invocation().unwrap().view(),
                        state.classification_invocation().unwrap().view(),
                        state.btw_invocation().unwrap().view(),
                    ] {
                        assert_eq!(invocation, attempt.summary_invocation().view());
                        invocations.push(serde_json::to_value(invocation).unwrap());
                    }
                    assert_eq!(serde_json::to_value(attempt.view()).unwrap(), admitted);
                }
            }
            for profile in [None, Some("off"), Some("fast"), Some("balanced")] {
                let mut selection = ModelSelection::of(ModelRef::parse("p/m").unwrap());
                selection.profile = profile.map(ModelProfileId::new);
                let frozen = bindings.freeze(&selection).unwrap();
                assert!(
                    frozen
                        .catalog_model_view()
                        .reasoning_profile_order
                        .is_none()
                );
                assert!(
                    serde_json::to_value(frozen.catalog_model_view())
                        .unwrap()
                        .get("reasoningProfileOrder")
                        .is_none()
                );
                invocations.push(serde_json::to_value(&frozen).unwrap());
            }
            if let Some(baseline) = &baseline {
                assert_eq!(&invocations, baseline);
            } else {
                baseline = Some(invocations);
            }
        }
    }

    #[test]
    fn reasoning_order_rejects_invalid_toml_and_validates_without_a_default_model() {
        for declaration in [
            "[]",
            "[\"fast\"]",
            "[\"off\", \"off\", \"balanced\"]",
            "[\"off\", \"foreign\", \"balanced\"]",
            "[\"bad/id\"]",
        ] {
            let text = CATALOG.replace(
                "default_profile = \"balanced\"",
                &format!("default_profile = \"balanced\"\nreasoning_profile_order = {declaration}"),
            );
            assert!(
                ModelCatalog::from_toml_slice(text.as_bytes()).is_err(),
                "{declaration}"
            );
            let layer = crate::toml_authoring::parse::<crate::local_runtime::authoring::RuntimeLayer>(
                text.as_bytes(),
            );
            if let Ok(layer) = layer {
                assert!(layer.agent.is_none());
                assert!(
                    ModelCatalog::validate_entries(ModelCatalogDocument::from(Catalog {
                        providers: layer.providers.unwrap(),
                        models: layer.models.unwrap(),
                    }))
                    .is_err()
                );
            }
        }
    }

    #[test]
    fn image_route_limits_are_frozen_per_model_and_profile_input_window() {
        let source = CATALOG.replace("input_modalities = [\"text\"]", r#"input_modalities = ["text", "image"]
image_budget = { max_images = 73, max_base64_bytes = 4096, max_pixels = 8192, max_tokens = 150000 }"#);
        let catalog = ModelCatalog::from_toml_slice(source.as_bytes()).unwrap();
        let bindings = registry(&catalog);
        let mut selection = ModelSelection::of(ModelRef::parse("p/m").unwrap());
        let frozen = bindings.resolve(&selection).unwrap().invocation_config();
        let budget = frozen.capabilities.image_budget.unwrap();
        assert_eq!(
            (
                budget.max_images,
                budget.max_base64_bytes,
                budget.max_pixels
            ),
            (73, 4096, 8192)
        );
        assert_eq!(budget.max_tokens, 128_000 - 6_400 - 4_096);
        selection.profile = Some(ModelProfileId::new("fast"));
        let fast = bindings.resolve(&selection).unwrap();
        assert_eq!(
            fast.capabilities().request_image_budget().max_tokens,
            128_000 - 6_400 - 1_024
        );
        assert_eq!(frozen.capabilities.request_image_budget(), budget);
    }

    #[test]
    fn native_schema_claim_defaults_false_and_survives_authoring_and_frozen_views() {
        let omitted = ModelCatalog::from_toml_slice(CATALOG.as_bytes()).unwrap();
        let selected = ModelRef::parse("p/m").unwrap();
        assert!(
            !omitted
                .model(&selected)
                .unwrap()
                .capabilities
                .json_schema_output
        );
        for enabled in [false, true] {
            let source = CATALOG.replace(
                "output_modalities = [\"text\"]",
                &format!("output_modalities = [\"text\"]\njson_schema_output = {enabled}"),
            );
            let authored: Catalog = crate::toml_authoring::parse(source.as_bytes()).unwrap();
            let written = crate::toml_authoring::write(&authored).unwrap();
            let read = ModelCatalog::from_toml_slice(written.as_bytes()).unwrap();
            assert_eq!(
                read.model(&selected)
                    .unwrap()
                    .capabilities
                    .json_schema_output,
                enabled
            );
            let bindings = registry(&read);
            let mut selection = ModelSelection::of(selected.clone());
            for profile in [None, Some("fast"), Some("off")] {
                selection.profile = profile.map(ModelProfileId::new);
                let invocation = bindings.resolve(&selection).unwrap();
                assert_eq!(invocation.capabilities().json_schema_output, enabled);
                let view = serde_json::to_value(invocation.view()).unwrap();
                assert_eq!(view["capabilities"]["jsonSchemaOutput"], enabled);
                assert_eq!(view["declaredCapabilities"]["jsonSchemaOutput"], enabled);
                let before = invocation.view();
                // A separately authored replacement cannot mutate an admitted invocation.
                let replacement = registry(&omitted).resolve(&selection).unwrap();
                assert!(!replacement.capabilities().json_schema_output);
                assert_eq!(invocation.view(), before);
            }
            for model in bindings.catalog_view().models {
                assert_eq!(model.declared_capabilities.json_schema_output, enabled);
                assert_eq!(model.effective_capabilities.json_schema_output, enabled);
            }
        }
    }

    #[test]
    fn written_catalogs_keep_json_strings_and_reread_to_the_same_catalog() {
        let document: Catalog = crate::toml_authoring::parse(CATALOG.as_bytes()).unwrap();
        let written = crate::toml_authoring::write(&document).unwrap();
        let table = written.parse::<toml::Table>().unwrap();
        assert!(
            table["models"]["p/plain"]["request_params"].is_str(),
            "{written}"
        );
        assert!(
            table["models"]["p/m"]["profiles"]["balanced"]["request_params"].is_str(),
            "{written}"
        );
        assert!(
            table["models"]["p/m"].get("request_params").is_none(),
            "{written}"
        );
        assert_eq!(
            ModelCatalog::from_toml_slice(written.as_bytes()).unwrap(),
            ModelCatalog::from_toml_slice(CATALOG.as_bytes()).unwrap()
        );
        // Client JSON carries the structured objects.
        let value = serde_json::to_value(&document).unwrap();
        assert_eq!(
            value["models"]["p/m"]["profiles"]["fast"]["request_params"],
            json!({"reasoning_effort":"low"})
        );
        assert_eq!(value["models"]["p/m"]["default_profile"], "balanced");
        assert_eq!(serde_json::from_value::<Catalog>(value).unwrap(), document);
    }

    #[test]
    fn obsolete_and_invalid_authoring_fails_with_field_paths() {
        let fast = r#"request_params = '{"reasoning_effort":"low"}'"#;
        for (original, replacement, expected) in [
            (
                fast,
                r#"request_params = { reasoning_effort = "low" }"#,
                "models.p/m.profiles.fast.request_params must be a JSON-encoded string",
            ),
            (
                fast,
                r#"request_params = '{"reasoning_effort":"low","reasoning_effort":"high"}'"#,
                "models.p/m.profiles.fast.request_params repeats a JSON object key (at line 1, column 44 of the JSON text)",
            ),
            (
                fast,
                r#"request_params = '["low"]'"#,
                "models.p/m.profiles.fast.request_params must encode a JSON object",
            ),
            (
                PLAIN_PARAMS,
                r#"request_params = '{"future":'"#,
                "models.p/plain.request_params is not valid JSON",
            ),
            (
                PLAIN_PARAMS,
                "request_params_json = '{}'",
                "unknown field `request_params_json`",
            ),
            (
                "default_profile = \"balanced\"",
                "default_profile = \"balanced\"\n[models.\"p/m\".reasoning]\ndefault_profile = \"off\"",
                "unknown field `reasoning`",
            ),
            (
                "output_modalities = [\"text\"]",
                "output_modalities = [\"text\"]\nreasoning = true",
                "unknown field `reasoning`",
            ),
            (
                "output_modalities = [\"text\"]",
                "output_modalities = [\"text\"]\ntool_calls = false",
                "unknown field `tool_calls`",
            ),
            (
                "[models.\"p/m\".profiles.off]",
                "[models.\"p/m\".profiles.off]\nreasoning_enabled = false",
                "unknown field `reasoning_enabled`",
            ),
        ] {
            let text = CATALOG.replace(original, replacement);
            assert_ne!(text, CATALOG);
            let error = ModelCatalog::from_toml_slice(text.as_bytes()).unwrap_err();
            assert!(matches!(error, ModelCatalogError::Syntax { .. }), "{error}");
            assert!(error.to_string().contains(expected), "{expected}: {error}");
        }
    }

    #[test]
    fn semantic_toml_diagnostics_use_authoring_field_names() {
        for (old, new, expected) in [
            ("https://example.invalid/v1", "relative", "base_url"),
            ("$NOT_CAPTURED", "", "api_key"),
            (
                "max_output_tokens = 4096\ndefault_profile",
                "max_output_tokens = 128000\ndefault_profile",
                "max_output_tokens",
            ),
            (
                "default_profile = \"balanced\"",
                "default_profile = \"missing\"",
                "default_profile",
            ),
            (
                "default_profile = \"balanced\"",
                "",
                "must declare default_profile",
            ),
            (
                "default_profile = \"balanced\"",
                "default_profile = \"balanced\"\nrequest_params = '{}'",
                "must not declare model-level request_params",
            ),
            (
                "max_output_tokens = 1024",
                "max_output_tokens = 4097",
                "max_output_tokens 4097",
            ),
        ] {
            let text = CATALOG.replace(old, new);
            assert_ne!(text, CATALOG, "{old}");
            let error = ModelCatalog::from_toml_slice(text.as_bytes()).unwrap_err();
            assert!(error.to_string().contains(expected), "{expected}: {error}");
        }
    }

    #[test]
    fn protected_keys_fail_at_their_owned_layer() {
        for key in ["model", "messages", "stream", "max_completion_tokens"] {
            for (original, layer) in [
                (PLAIN_PARAMS, "model request parameters"),
                (
                    r#"request_params = '{"thinking":{"type":"disabled"}}'"#,
                    "model profile request parameters",
                ),
            ] {
                let text =
                    CATALOG.replace(original, &format!("request_params = '{{\"{key}\":true}}'"));
                assert_ne!(text, CATALOG);
                let error = ModelCatalog::from_toml_slice(text.as_bytes()).unwrap_err();
                assert!(matches!(error, ModelCatalogError::ProtectedKey { .. }));
                let message = error.to_string();
                assert!(message.contains(layer), "{message}");
                assert!(
                    message.contains(&format!("protected wire key {key:?}")),
                    "{message}"
                );
            }
        }
    }
}
