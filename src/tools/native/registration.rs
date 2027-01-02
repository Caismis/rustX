//! The bounded registration contract of the native tool plane.
//!
//! Every native capability owns one module boundary and constructs itself:
//! a tool module exposes exactly one `registration(...)` function returning
//! the [`NativeToolRegistration`] object of its canonical [`ToolDefinition`],
//! [`ToolExecutor`], and optional business-argument normalizer.
//! [`register_native_tools`] only composes the
//! known native tools — there is no discovery, no factory, no plugin
//! loading, and no registration macro. The registration object is internal to
//! the native plane; the public tool-plane API stays [`ToolDefinition`],
//! [`ToolExecutor`], [`ToolRegistry`], and [`ToolExecutionResult`].
//!
//! [`ToolRegistry`]: crate::tools::executor::ToolRegistry
//! [`ToolExecutionResult`]: rustx_transcript::tools::types::ToolExecutionResult
//!
//! A native tool's canonical input schema is *generated* from its typed
//! input contract instead of being handwritten JSON: the Rust input type is
//! the single source of truth for the model-facing argument contract, and
//! the generated schema is exactly what the registry validates invocations
//! against before dispatch.
//!
//! ```text
//! Rust input type -> generated schema -> ToolDefinition
//! ```
//!
//! MCP and Python tools keep supplying their schema externally; both paths
//! converge on the same [`ToolDefinition`] at the registry boundary.
//!
//! [`register_native_tools`]: super::register_native_tools

use std::collections::BTreeMap;
use std::sync::Arc;

use schemars::generate::{SchemaGenerator, SchemaSettings};
use schemars::transform::{Transform, transform_subschemas};
use schemars::{JsonSchema, Schema};

use crate::runtime::identity::ToolId;
use crate::tools::executor::{BusinessArgumentNormalizer, ToolExecutor};
use rustx_transcript::tools::types::{
    ToolDefinition, ToolInvocationPolicy, ToolOrigin, ToolReplayPolicy,
};

pub(crate) struct NativeToolRegistration {
    pub(crate) foreground: rustx_transcript::tools::deadline::ForegroundPolicy,
    pub(crate) definition: ToolDefinition,
    pub(crate) executor: Arc<dyn ToolExecutor>,
    pub(crate) normalizer: BusinessArgumentNormalizer,
    pub(crate) resource_permissions:
        Option<rustx_declarations::runtime::permission::resource::ResourcePermissionSet>,
    pub(crate) resource_permission_targets:
        BTreeMap<String, rustx_declarations::runtime::permission::resource::ResourcePermissionSet>,
}

impl NativeToolRegistration {
    pub(super) const fn ordinary_foreground() -> rustx_transcript::tools::deadline::ForegroundPolicy
    {
        rustx_transcript::tools::deadline::ForegroundPolicy::Leaf
    }

    pub(super) fn new(definition: ToolDefinition, executor: Arc<dyn ToolExecutor>) -> Self {
        Self {
            definition,
            executor,
            foreground: Self::ordinary_foreground(),
            normalizer: identity_arguments,
            resource_permissions: None,
            resource_permission_targets: BTreeMap::new(),
        }
    }

    #[must_use]
    pub(super) fn with_resource_permissions(
        mut self,
        permissions: rustx_declarations::runtime::permission::resource::ResourcePermissionSet,
    ) -> Self {
        self.resource_permissions = Some(permissions);
        self.resource_permission_targets.clear();
        self
    }

    #[must_use]
    pub(super) fn with_resource_permission_targets(
        mut self,
        targets: BTreeMap<
            String,
            rustx_declarations::runtime::permission::resource::ResourcePermissionSet,
        >,
    ) -> Self {
        self.resource_permissions = None;
        self.resource_permission_targets = targets;
        self
    }

    pub(super) fn with_foreground_policy(
        mut self,
        policy: rustx_transcript::tools::deadline::ForegroundPolicy,
    ) -> Self {
        self.foreground = policy;
        self
    }

    pub(super) fn with_normalizer(mut self, normalizer: BusinessArgumentNormalizer) -> Self {
        self.normalizer = normalizer;
        self
    }

    pub(crate) fn into_tool_registration(self) -> crate::tools::executor::ToolRegistration {
        let Self {
            definition,
            executor,
            normalizer,
            foreground,
            resource_permissions,
            resource_permission_targets,
        } = self;
        crate::tools::executor::ToolRegistration::from_parts(
            definition,
            executor,
            normalizer,
            foreground,
            resource_permissions,
            resource_permission_targets,
        )
    }
}

#[allow(clippy::unnecessary_wraps)]
fn identity_arguments(arguments: &serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(arguments.clone())
}

pub(crate) fn native_definition<I: JsonSchema + 'static>(
    id: &str,
    name: &str,
    description: &str,
    policy: ToolInvocationPolicy,
    output_schema: serde_json::Value,
) -> ToolDefinition {
    ToolDefinition {
        output_schema: Some(output_schema.into()),
        id: ToolId::new(id),
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema: input_schema::<I>(),
        execution_policy: policy.execution,
        replay_policy: match id {
            "tool-read" | "tool-find" | "tool-grep" | "tool-ls" => ToolReplayPolicy::Idempotent,
            _ => ToolReplayPolicy::Never,
        },
        origin: ToolOrigin::Builtin,
    }
}

pub(crate) fn input_schema<I: JsonSchema + 'static>() -> Arc<serde_json::Value> {
    // Only this closed set of native Rust input types enters the cache. No
    // authored schema, credential, executor or conversation authority lives here.
    static SCHEMAS: std::sync::LazyLock<
        std::sync::Mutex<std::collections::HashMap<std::any::TypeId, Arc<serde_json::Value>>>,
    > = std::sync::LazyLock::new(std::sync::Mutex::default);
    let mut schemas = SCHEMAS.lock().expect("native schema cache");
    Arc::clone(
        schemas
            .entry(std::any::TypeId::of::<I>())
            .or_insert_with(|| Arc::new(generate_input_schema::<I>())),
    )
}

pub(super) fn output_schema<T: JsonSchema>() -> serde_json::Value {
    let mut settings = SchemaSettings::draft2020_12().for_serialize();
    settings.inline_subschemas = true;
    settings.meta_schema = None;
    SchemaGenerator::new(settings)
        .into_root_schema_for::<T>()
        .to_value()
}

fn generate_input_schema<I: JsonSchema>() -> serde_json::Value {
    let mut settings = SchemaSettings::draft2020_12().with_transform(OptionalIsAbsentNotNull);
    settings.inline_subschemas = true;
    settings.meta_schema = None;
    let mut schema = SchemaGenerator::new(settings)
        .into_root_schema_for::<I>()
        .to_value();
    let object = schema
        .as_object_mut()
        .expect("native tool input contracts generate root object schemas");
    object.remove("title");
    object.remove("description");
    object.insert("type".into(), serde_json::json!("object"));
    schema
}

#[cfg(test)]
mod sharing_tests {
    #[test]
    fn native_schema_is_shared_by_input_type_and_detaches_only_for_edits() {
        type Input = std::collections::BTreeMap<String, String>;
        let original = super::input_schema::<Input>();
        let mut edited = super::input_schema::<Input>();
        assert!(std::sync::Arc::ptr_eq(&original, &edited));
        let before = serde_json::to_vec(&original).unwrap();
        std::sync::Arc::make_mut(&mut edited)["description"] = serde_json::json!("different");
        assert_eq!(serde_json::to_vec(&original).unwrap(), before);
        assert!(!std::sync::Arc::ptr_eq(&original, &edited));
        assert!(std::sync::Arc::ptr_eq(
            &original,
            &super::input_schema::<Input>()
        ));
    }
}

/// The native input-contract rule that an optional property means an
/// *absent* property.
///
/// A Rust `Option<T>` field is excluded from `required` — that is the
/// optionality the model contract needs — but the schema generator also
/// widens the property's type union to `["T", "null"]` by default. That
/// would give omission two model-facing spellings (absent and `null`) for
/// one meaning, so the union is collapsed back to the inner type here, at
/// the one boundary that generates native input schemas.
///
/// The rule is deliberately narrow: only a type *union* that still has a
/// non-null member loses its `"null"` entry. A schema whose only type is
/// `null`, and an explicit `anyOf`/`const` alternative, are left untouched,
/// so a tool that ever needs `null` as a meaningful business value can
/// still express it explicitly in its own input contract.
///
/// Collapsing the union alone is not the whole rule, because the generator
/// widens an optional property in two further places that would otherwise
/// contradict the collapsed type:
///
/// - an `Option<SomeEnum>` also gains a `null` **enum member**, leaving a
///   `{"type": "string", "enum": [..., null]}` schema no instance can
///   satisfy through that member; and
/// - a defaulted optional gains `"default": null`, which advertises `null`
///   as the property's resting value when the contract's resting value is
///   the property's absence.
///
/// Both are removed under exactly the same condition as the union collapse —
/// a property that was widened for optionality — so a contract that means
/// `null` on its own terms keeps saying so.
#[derive(Debug, Clone, Copy)]
struct OptionalIsAbsentNotNull;

impl Transform for OptionalIsAbsentNotNull {
    fn transform(&mut self, schema: &mut Schema) {
        let collapsed = schema
            .get_mut("type")
            .and_then(serde_json::Value::as_array_mut)
            .filter(|types| types.iter().any(|entry| entry != "null"))
            .map(|types| {
                types.retain(|entry| entry != "null");
                types.clone()
            });
        if let Some(mut types) = collapsed {
            let value = if types.len() == 1 {
                types.remove(0)
            } else {
                serde_json::Value::Array(types)
            };
            schema.insert("type".to_owned(), value);
            if let Some(members) = schema
                .get_mut("enum")
                .and_then(serde_json::Value::as_array_mut)
                && members.iter().any(serde_json::Value::is_null)
                && members.iter().any(|member| !member.is_null())
            {
                members.retain(|member| !member.is_null());
            }
            if schema
                .get("default")
                .is_some_and(serde_json::Value::is_null)
            {
                schema.remove("default");
            }
        }
        transform_subschemas(self, schema);
    }
}
