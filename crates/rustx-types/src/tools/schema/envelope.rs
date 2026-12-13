//! Resolve only owner-supplied resources. Intern schemas by both resource
//! identity and instance location so nested references retain their rules.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use referencing::{Draft, Registry, Resolved, Resolver, Resource};
use serde_json::{Map, Value, json};

use super::{ELEVATION_REASON_DESCRIPTION, ELEVATION_REASON_FIELD, SchemaError, projection};
#[cfg(test)]
use super::{build_validator, compile_business_validator};

mod compact;

/// A reference can describe the invocation itself or a nested business value.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Instance {
    Call,
    Nested,
}

pub(super) fn compile_model_schema(
    canonical: &Value,
    supports_elevation: bool,
) -> Result<Value, SchemaError> {
    validate_declaration(canonical)?;
    let resource = Resource::from_contents(canonical.clone());
    let root_uri = referencing::ResourceRef::new(resource.contents(), resource.draft())
        .id()
        .unwrap_or("json-schema:///")
        .to_owned();
    let registry = Registry::new()
        .retriever(referencing::DefaultRetriever)
        .add(&root_uri, resource)
        .map_err(invalid_schema)?
        .prepare()
        .map_err(invalid_schema)?;
    let resolver =
        registry.resolver(referencing::uri::from_str(&root_uri).map_err(invalid_schema)?);
    let root_uri = resolver.base_uri().as_str().to_owned();
    let mut graph = ResourceGraph {
        registry: &registry,
        supports_elevation,
        keys: HashMap::new(),
        resources: BTreeMap::new(),
        dynamic_names: BTreeSet::new(),
        dynamic_scope: false,
    };
    let (contents, root_resolver, draft) =
        resolved_parts(resolver.lookup("#").map_err(invalid_schema)?);
    let call = graph.target(contents, &root_resolver, draft, Instance::Call)?;
    let (mut schema, resources, dialect) = graph.finish(&root_uri, &call)?;
    // Older dialects ignore every sibling of a $ref. Put that assertion in
    // allOf so the call's object type and metadata remain visible and active.
    if !schema.is_object()
        || projection::legacy_reference(&schema, draft)
        || schema.get("type").is_some_and(|kind| kind != "object")
    {
        schema = json!({"allOf":[schema]});
    }
    schema["type"] = json!("object");
    if supports_elevation {
        schema["properties"][ELEVATION_REASON_FIELD] = json!({
            "type":"string", "description":ELEVATION_REASON_DESCRIPTION
        });
    }
    if canonical.get("$schema").is_some() || draft != Draft::default() {
        schema["$schema"] = json!(dialect);
    }
    // Anonymous dynamic resources retain the validator's default base URI.
    // Give the document a distinct base so references still enter that resource.
    if resources.get("json-schema:///").is_some() {
        let mut base = "urn:rustx:tool".to_owned();
        while resources.get(&base).is_some() {
            base.push('_');
        }
        schema["$id"] = json!(base);
    }
    if resources
        .as_object()
        .is_some_and(|resources| !resources.is_empty())
    {
        schema["$defs"] = resources;
    }
    Ok(schema)
}

/// Validate a declaration's schema structure without resolving its references.
/// Catalog observation uses this check. Executable admissions also compile the
/// business validator to check active references.
pub(super) fn validate_declaration(schema: &Value) -> Result<(), SchemaError> {
    // Generated draft validators check the declaration only. They do not resolve
    // external resources, so this path cannot retain bundled meta-schema trees
    // or fetch a dialect URI.
    let draft = Draft::default().detect(schema);
    let result = match draft {
        Draft::Draft4 => jsonschema::draft4::meta::validate(schema),
        Draft::Draft6 => jsonschema::draft6::meta::validate(schema),
        Draft::Draft7 => jsonschema::draft7::meta::validate(schema),
        Draft::Draft201909 => jsonschema::draft201909::meta::validate(schema),
        Draft::Draft202012 => jsonschema::draft202012::meta::validate(schema),
        // Unknown and future drafts are not a known closed dialect. Reject them instead of
        // guessing a validator or fetching their meta-schema.
        _ => {
            return Err(SchemaError::InvalidSchema(format!(
                "unsupported schema dialect {draft:?}"
            )));
        }
    };
    result.map_err(invalid_schema)
}

/// The resolved draft is the registry's inherited resource dialect, not a
/// fresh `$schema` guess from the target fragment.
fn resolved_parts(resolved: Resolved<'_>) -> (&Value, Resolver<'_>, Draft) {
    resolved.into_inner()
}

struct ResourceNodes<'a> {
    original_root: &'a Value,
    draft: Draft,
    root_name: Option<String>,
    nodes: Map<String, Value>,
}

/// Reference resolution always uses the original registry. Emitted nodes are
/// grouped by that registry's resource identity, preserving dialect and dynamic
/// scope while replacing static references with their resolved node addresses.
struct ResourceGraph<'a> {
    registry: &'a Registry<'a>,
    supports_elevation: bool,
    keys: HashMap<(usize, String, Draft, Instance), String>,
    resources: BTreeMap<String, ResourceNodes<'a>>,
    dynamic_names: BTreeSet<String>,
    dynamic_scope: bool,
}

impl<'a> ResourceGraph<'a> {
    fn resolver_at(&self, uri: &str) -> Result<Resolver<'a>, SchemaError> {
        Ok(self
            .registry
            .resolver(referencing::uri::from_str(uri).map_err(invalid_schema)?))
    }

    fn ensure_resource(&mut self, resolver: &Resolver<'a>) -> Result<(), SchemaError> {
        let uri = resolver.base_uri().as_str().to_owned();
        if self.resources.contains_key(&uri) {
            return Ok(());
        }
        let root = resolver.lookup("#").map_err(invalid_schema)?;
        let (contents, _, draft) = resolved_parts(root);
        self.resources.insert(
            uri,
            ResourceNodes {
                original_root: contents,
                draft,
                root_name: None,
                nodes: Map::new(),
            },
        );
        Ok(())
    }

    fn target(
        &mut self,
        source: &'a Value,
        resolver: &Resolver<'a>,
        draft: Draft,
        instance: Instance,
    ) -> Result<String, SchemaError> {
        self.ensure_resource(resolver)?;
        let uri = resolver.base_uri().as_str().to_owned();
        let key = (
            std::ptr::from_ref(source) as usize,
            uri.clone(),
            draft,
            instance,
        );
        if let Some(name) = self.keys.get(&key) {
            return Ok(name.clone());
        }
        let name = format!("schema{}", self.keys.len());
        self.keys.insert(key, name.clone());
        // Install the address before following references, including cycles.
        self.resource_mut(&uri)?
            .nodes
            .insert(name.clone(), json!({}));
        let node = self.node(source, resolver, draft, instance)?;
        self.resource_mut(&uri)?.nodes.insert(name.clone(), node);
        Ok(name)
    }

    fn reference(
        &mut self,
        source: &'a Value,
        resolver: &Resolver<'a>,
        draft: Draft,
        instance: Instance,
    ) -> Result<Value, SchemaError> {
        let name = self.target(source, resolver, draft, instance)?;
        Ok(json!({"$ref": format!("{}#/definitions/{name}", resolver.base_uri().as_str())}))
    }

    fn node(
        &mut self,
        source: &'a Value,
        resolver: &Resolver<'a>,
        draft: Draft,
        instance: Instance,
    ) -> Result<Value, SchemaError> {
        if source.is_boolean() {
            return Ok(source.clone());
        }
        if projection::legacy_reference(source, draft)
            && let Some(reference) = source.get("$ref").and_then(Value::as_str)
        {
            // These dialects ignore every sibling of an active $ref, including
            // an id. Moving a document and injecting an id would change that.
            return self.static_reference(resolver, reference, instance);
        }
        let applicators = if instance == Instance::Call {
            projection::check_reserved(source)?;
            projection::applicators(source, draft)
        } else {
            Vec::new()
        };
        self.dynamic_scope |= match draft {
            Draft::Draft201909 => {
                source.get("$recursiveRef").is_some() || source.get("$recursiveAnchor").is_some()
            }
            Draft::Draft202012 => {
                source.get("$dynamicRef").is_some() || source.get("$dynamicAnchor").is_some()
            }
            _ => false,
        };
        let mut emitted = source.clone();
        if let Some(object) = emitted.as_object_mut() {
            remove_inert_schemas(source, object);
            object.remove("id");
            object.remove("$id");
            let resource = self
                .resources
                .get(resolver.base_uri().as_str())
                .ok_or_else(|| {
                    SchemaError::InvalidSchema(
                        "business resource disappeared during compilation".into(),
                    )
                })?;
            if instance == Instance::Call {
                object.remove("$anchor");
            }
            if instance == Instance::Call || std::ptr::eq(resource.original_root, source) {
                object.remove("$dynamicAnchor");
                object.remove("$recursiveAnchor");
            }
        }
        if let Some(reference) = source.get("$ref").and_then(Value::as_str) {
            let rewritten = self.static_reference(resolver, reference, instance)?;
            emitted["$ref"] = rewritten["$ref"].clone();
        }
        if draft == Draft::Draft202012
            && let Some(reference) = source.get("$dynamicRef").and_then(Value::as_str)
        {
            if instance == Instance::Call {
                // A call has one entry scope. Resolve its override here, before
                // nested references can enter different dynamic scopes.
                let rewritten = self.static_reference(resolver, reference, instance)?;
                emitted["$dynamicRef"] = rewritten["$ref"].clone();
            } else {
                self.dynamic_reference(resolver, reference, &mut emitted)?;
            }
        }
        map_schema_children(
            source,
            &mut emitted,
            &schema_children(source, draft),
            &mut |child| {
                if child.is_boolean() {
                    return Ok(child.clone());
                }
                let child_draft = draft.detect(child);
                let child_resolver = resolver
                    .in_subresource(child_draft.create_resource_ref(child))
                    .map_err(invalid_schema)?;
                let child_instance = if applicators.iter().any(|node| std::ptr::eq(*node, child)) {
                    Instance::Call
                } else {
                    Instance::Nested
                };
                self.reference(child, &child_resolver, child_draft, child_instance)
            },
        )?;
        if self.supports_elevation && instance == Instance::Call {
            projection::admit_metadata(&mut emitted, draft);
        }
        Ok(emitted)
    }

    fn static_reference(
        &mut self,
        resolver: &Resolver<'a>,
        reference: &str,
        instance: Instance,
    ) -> Result<Value, SchemaError> {
        match resolver.lookup(reference) {
            Ok(target) => {
                let (contents, target_resolver, draft) = resolved_parts(target);
                self.reference(contents, &target_resolver, draft, instance)
            }
            // Preserve unresolved refs in the same resource. The validators
            // decide whether a ref is active under this schema's dialect and
            // applicators, including unevaluated collectors observing `if`.
            Err(_) => Ok(json!({"$ref": reference})),
        }
    }

    fn dynamic_reference(
        &mut self,
        resolver: &Resolver<'a>,
        reference: &str,
        emitted: &mut Value,
    ) -> Result<(), SchemaError> {
        // Resolve the lexical target without one call path's dynamic scope;
        // the emitted engine must choose each invocation's override itself.
        let lexical = self.resolver_at(resolver.base_uri().as_str())?;
        let Ok(target) = lexical.lookup(reference) else {
            // Leave unresolved refs for the validators to check in context.
            return Ok(());
        };
        let (contents, target_resolver, draft) = resolved_parts(target);
        self.target(contents, &target_resolver, draft, Instance::Nested)?;
        let absolute = referencing::uri::resolve_against(&resolver.base_uri().borrow(), reference)
            .map_err(invalid_schema)?;
        let fragment = absolute.fragment().map_or("", |fragment| fragment.as_str());
        if fragment.is_empty() || fragment.starts_with('/') {
            let rewritten = self.reference(contents, &target_resolver, draft, Instance::Nested)?;
            emitted["$dynamicRef"] = rewritten["$ref"].clone();
        } else {
            self.dynamic_names.insert(fragment.to_owned());
        }
        // Named dynamic anchors must retain their name and resource scope.
        Ok(())
    }

    fn close_dynamic_anchors(&mut self) -> Result<(), SchemaError> {
        loop {
            let previous = self.keys.len();
            let resources: Vec<_> = self.resources.keys().cloned().collect();
            let names: Vec<_> = self.dynamic_names.iter().cloned().collect();
            for uri in resources {
                let resolver = self.resolver_at(&uri)?;
                // Dynamic and recursive lookups enter the authored resource,
                // never the version extended for a top-level call.
                let (root, root_resolver, draft) =
                    resolved_parts(resolver.lookup("#").map_err(invalid_schema)?);
                let root_name = self.target(root, &root_resolver, draft, Instance::Nested)?;
                self.resource_mut(&uri)?.root_name = Some(root_name);
                for name in &names {
                    if let Ok(target) = resolver.lookup(&format!("#{name}")) {
                        let (contents, target_resolver, draft) = resolved_parts(target);
                        if contents.get("$dynamicAnchor").and_then(Value::as_str)
                            == Some(name.as_str())
                        {
                            self.target(contents, &target_resolver, draft, Instance::Nested)?;
                        }
                    }
                }
            }
            if self.keys.len() == previous {
                return Ok(());
            }
        }
    }

    fn resource_mut(&mut self, uri: &str) -> Result<&mut ResourceNodes<'a>, SchemaError> {
        self.resources.get_mut(uri).ok_or_else(|| {
            SchemaError::InvalidSchema(format!("missing compiled business resource {uri:?}"))
        })
    }

    fn finish(
        mut self,
        root_uri: &str,
        call_name: &str,
    ) -> Result<(Value, Value, &'static str), SchemaError> {
        let root = self
            .resources
            .get(root_uri)
            .ok_or_else(|| SchemaError::InvalidSchema("missing compiled business root".into()))?;
        // Static references share one document base when their dialects agree.
        // Hoist the resolved schemas into root $defs for provider tool requests.
        if !self.dynamic_scope
            && self
                .keys
                .keys()
                .all(|(_, _, draft, _)| *draft == root.draft)
        {
            let references: HashMap<_, _> = self
                .resources
                .iter()
                .flat_map(|(uri, resource)| {
                    resource.nodes.keys().map(move |name| {
                        (
                            format!("{uri}#/definitions/{name}"),
                            format!("#/$defs/{name}"),
                        )
                    })
                })
                .collect();
            let mut definitions = Map::new();
            for resource in self.resources.values() {
                for (name, node) in &resource.nodes {
                    definitions.insert(name.clone(), local_schema(node, root.draft, &references)?);
                }
            }
            let (schema, definitions) = compact::inline_single_use(
                &json!({"$ref": format!("#/$defs/{call_name}")}),
                &definitions,
                root.draft,
            )?;
            return Ok((schema, Value::Object(definitions), dialect_uri(root.draft)?));
        }
        // Resource boundaries retain dynamic scope and mixed-dialect assertions.
        self.close_dynamic_anchors()?;
        let mut resources = Map::new();
        for (uri, nodes) in self.resources {
            let root_name = nodes.root_name.ok_or_else(|| {
                SchemaError::InvalidSchema(format!("missing business root for {uri:?}"))
            })?;
            // An outer metaschema validates every schema under `definitions`
            // using its own dialect. Keep authored assertions in an annotation
            // on their original resource; its schema index contains only refs
            // and anchors, valid in every supported dialect. Following an index
            // reference still enters the original resource and dialect.
            let mut index = Map::new();
            for (name, node) in &nodes.nodes {
                let mut entry = json!({"allOf": [{
                    "$ref": format!("{uri}#/x-rustx-schema-nodes/{name}")
                }]});
                for key in ["$schema", "$anchor", "$dynamicAnchor", "$recursiveAnchor"] {
                    if let Some(value) = node.get(key) {
                        entry[key] = value.clone();
                    }
                }
                index.insert(name.clone(), entry);
            }
            let mut resource = json!({
                "$schema": dialect_uri(nodes.draft)?,
                "definitions": index,
                "x-rustx-schema-nodes": nodes.nodes,
                "allOf": [{"$ref": format!("{uri}#/definitions/{root_name}")}],
            });
            resource[if nodes.draft == Draft::Draft4 {
                "id"
            } else {
                "$id"
            }] = json!(uri);
            for key in ["$dynamicAnchor", "$recursiveAnchor"] {
                if let Some(value) = nodes.original_root.get(key) {
                    resource[key] = value.clone();
                }
            }
            resources.insert(uri, resource);
        }
        Ok((
            json!({"$ref": format!("{root_uri}#/definitions/{call_name}")}),
            Value::Object(resources),
            dialect_uri(Draft::Draft202012)?,
        ))
    }
}

fn schema_children(source: &Value, draft: Draft) -> Vec<&Value> {
    let mut children: Vec<_> = draft.subresources_of(source).collect();
    // The validator also executes these legacy applicators in modern dialects.
    if let Some(dependencies) = source.get("dependencies").and_then(Value::as_object) {
        children.extend(dependencies.values().filter(|schema| schema.is_object()));
    }
    if source.get("items").is_some_and(Value::is_array)
        && let Some(additional) = source.get("additionalItems")
    {
        children.push(additional);
    }
    children
}

fn map_schema_children<'a>(
    original: &'a Value,
    emitted: &mut Value,
    candidates: &[&'a Value],
    transform: &mut impl FnMut(&'a Value) -> Result<Value, SchemaError>,
) -> Result<(), SchemaError> {
    if emitted.is_boolean() {
        return Ok(());
    }
    if candidates.iter().any(|node| std::ptr::eq(*node, original)) {
        *emitted = transform(original)?;
        return Ok(());
    }
    match (original, emitted) {
        (Value::Object(source), Value::Object(output)) => {
            for (key, value) in source {
                if let Some(target) = output.get_mut(key) {
                    map_schema_children(value, target, candidates, transform)?;
                }
            }
        }
        (Value::Array(source), Value::Array(output)) => {
            for (value, target) in source.iter().zip(output) {
                map_schema_children(value, target, candidates, transform)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn local_schema(
    source: &Value,
    draft: Draft,
    references: &HashMap<String, String>,
) -> Result<Value, SchemaError> {
    let mut emitted = source.clone();
    if let Some(object) = emitted.as_object_mut() {
        object.remove("$schema");
        object.remove("$anchor");
        if let Some(reference) = source.get("$ref").and_then(Value::as_str)
            && let Some(local) = references.get(reference)
        {
            object.insert("$ref".into(), json!(local));
        }
    }
    map_schema_children(
        source,
        &mut emitted,
        &schema_children(source, draft),
        &mut |child| local_schema(child, draft, references),
    )?;
    Ok(emitted)
}

/// Declarations and inactive applicators are not eagerly executable schemas.
/// Their original locations remain resolvable in the captured registry, so a
/// real reference can still compile one without compiling its unused peers.
fn remove_inert_schemas(original: &Value, emitted: &mut Map<String, Value>) {
    for name in ["definitions", "$defs", "contentSchema"] {
        emitted.remove(name);
    }
    if original.get("if").is_none() {
        emitted.remove("then");
        emitted.remove("else");
    }
    match original.get("items") {
        Some(Value::Array(_)) => {}
        // The current validator selects its false-items behavior without
        // compiling additionalItems. Preserve that literal relationship.
        Some(Value::Bool(false)) => {
            if let Some(additional) = emitted.get_mut("additionalItems") {
                *additional = Value::Bool(false);
            }
        }
        _ => {
            emitted.remove("additionalItems");
        }
    }
}

fn dialect_uri(draft: Draft) -> Result<&'static str, SchemaError> {
    match draft {
        Draft::Draft4 => Ok("http://json-schema.org/draft-04/schema#"),
        Draft::Draft6 => Ok("http://json-schema.org/draft-06/schema#"),
        Draft::Draft7 => Ok("http://json-schema.org/draft-07/schema#"),
        Draft::Draft201909 => Ok("https://json-schema.org/draft/2019-09/schema"),
        Draft::Draft202012 => Ok("https://json-schema.org/draft/2020-12/schema"),
        _ => Err(SchemaError::InvalidSchema(format!(
            "unsupported schema dialect {draft:?}"
        ))),
    }
}

fn invalid_schema(error: impl std::fmt::Display) -> SchemaError {
    SchemaError::InvalidSchema(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(canonical: &Value) -> Value {
        compile_model_schema(canonical, true).unwrap_or_else(|error| {
            panic!("business resources do not close: {canonical}: {error:?}")
        })
    }

    fn assert_projection(canonical: &Value, values: &[Value]) {
        let original = build_validator(canonical).expect("canonical schema validates");
        let compiled = build_validator(&project(canonical)).expect("flat schema validates");
        for business in values {
            for reason in [None, Some(json!("user requested the operation"))] {
                let mut invocation = business.clone();
                if let Some(reason) = reason {
                    invocation["elevation_reason"] = reason;
                }
                assert_eq!(
                    original.is_valid(business),
                    compiled.is_valid(&invocation),
                    "business validity changed: schema={canonical}, call={invocation}",
                );
            }
        }
    }

    #[test]
    fn business_object_constraints_do_not_constrain_runtime_metadata() {
        for canonical in [
            json!({"type": "object", "enum": [{}]}),
            json!({
                "type": "object",
                "properties": {"command": {"type": "string"}},
                "required": ["command"],
                "propertyNames": {"pattern": "^[a-z]+$"},
                "additionalProperties": false,
            }),
            json!({
                "type": "object",
                "patternProperties": {"^count$": {"type": "integer"}},
                "maxProperties": 1,
                "additionalProperties": false,
            }),
        ] {
            assert_projection(
                &canonical,
                &[
                    json!({}),
                    json!({"command": "status"}),
                    json!({"count": 1}),
                    json!({"count": "business"}),
                    json!({"command": "status", "extra": true}),
                ],
            );
        }
    }

    #[test]
    fn legacy_references_keep_ignored_siblings_recursion_and_literal_data() {
        for dialect in [
            "http://json-schema.org/draft-04/schema#",
            "http://json-schema.org/draft-06/schema#",
            "http://json-schema.org/draft-07/schema#",
        ] {
            let canonical = json!({
                "$schema": dialect,
                "type": "object",
                "$id": "https://ignored.example.test/",
                "$ref": "#/definitions/body",
                "required": ["ignored"],
                "definitions": {"body": {
                    "type": "object",
                    "properties": {
                        "child": {"$ref": "#"},
                        "literal": {"enum": [{"$ref": "#"}]},
                    },
                    "additionalProperties": false,
                }},
            });
            assert_projection(
                &canonical,
                &[
                    json!({}),
                    json!({"child": {"child": {}}}),
                    json!({"literal": {"$ref": "#"}}),
                    json!({"literal": {"$ref": "changed"}}),
                    json!({"child": {"elevation_reason": "business"}}),
                ],
            );
        }
    }

    #[test]
    fn modern_resources_keep_conjunction_and_dynamic_anchor_scope() {
        let canonical = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$id": "https://example.test/root",
            "type": "object",
            "$ref": "#/$defs/body",
            "required": ["left", "right"],
            "$defs": {
                "body": {
                    "type": "object",
                    "properties": {
                        "left": {"$ref": "https://example.test/left"},
                        "right": {"$ref": "https://example.test/right"},
                    },
                    "additionalProperties": false,
                },
                "left": {
                    "$id": "https://example.test/left", "$dynamicAnchor": "node",
                    "type": "object",
                    "properties": {"a": {"type": "integer"}, "child": {"$dynamicRef": "#node"}},
                    "additionalProperties": false,
                },
                "right": {
                    "$id": "https://example.test/right", "$dynamicAnchor": "node",
                    "type": "object",
                    "properties": {"b": {"type": "string"}, "child": {"$dynamicRef": "#node"}},
                    "additionalProperties": false,
                },
            },
        });
        assert_projection(
            &canonical,
            &[
                json!({}),
                json!({"left": {}, "right": {}}),
                json!({"left": {"child": {"a": 1}}, "right": {"child": {"b": "yes"}}}),
                json!({"left": {"child": {"b": "bad"}}, "right": {"child": {"a": 1}}}),
            ],
        );
    }

    #[test]
    fn dynamic_and_recursive_anchor_overrides_survive_a_strict_resource() {
        for (dialect, anchor, value, reference, target) in [
            (
                "https://json-schema.org/draft/2020-12/schema",
                "$dynamicAnchor",
                json!("node"),
                "$dynamicRef",
                "#node",
            ),
            (
                "https://json-schema.org/draft/2019-09/schema",
                "$recursiveAnchor",
                json!(true),
                "$recursiveRef",
                "#",
            ),
        ] {
            let mut canonical = json!({
                "$schema": dialect, "$id": "https://example.test/strict-tree",
                "type": "object", "$ref": "https://example.test/tree",
                "unevaluatedProperties": false,
                "$defs": {"tree": {
                    "$id": "https://example.test/tree", "type": "object",
                    "properties": {
                        "data": {"type": "integer"},
                        "children": {"type": "array", "items": {}},
                    },
                }},
            });
            canonical[anchor] = value.clone();
            canonical["$defs"]["tree"][anchor] = value;
            canonical["$defs"]["tree"]["properties"]["children"]["items"][reference] =
                json!(target);
            assert_projection(
                &canonical,
                &[
                    json!({}),
                    json!({"data": 1}),
                    json!({"data": 1, "extra": true}),
                    json!({"children": [{"data": 1}]}),
                    json!({"children": [{"data": 1, "extra": true}]}),
                ],
            );
        }
    }

    #[test]
    fn repeated_resource_calls_keep_distinct_dynamic_override_scopes() {
        let canonical = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$id": "https://example.test/root", "type": "object",
            "properties": {
                "left": {"$ref": "https://example.test/left"},
                "right": {"$ref": "https://example.test/right"},
            },
            "additionalProperties": false,
            "$defs": {
                "tree": {
                    "$id": "https://example.test/tree", "$dynamicAnchor": "node",
                    "type": "object", "properties": {
                        "data": {}, "child": {"$dynamicRef": "#node"},
                    },
                    "additionalProperties": false,
                },
                "left": {
                    "$id": "https://example.test/left", "$dynamicAnchor": "node",
                    "$ref": "https://example.test/tree",
                    "properties": {"data": {"type": "integer"}},
                },
                "right": {
                    "$id": "https://example.test/right", "$dynamicAnchor": "node",
                    "$ref": "https://example.test/tree",
                    "properties": {"data": {"type": "string"}},
                },
            },
        });
        assert_projection(
            &canonical,
            &[
                json!({"left": {"child": {"data": 1}}, "right": {"child": {"data": "yes"}}}),
                json!({"left": {"child": {"data": "bad"}}, "right": {"child": {"data": 1}}}),
                json!({"left": {"child": {"child": {"data": 1}}}}),
                json!({"right": {"child": {"child": {"data": "yes"}}}}),
            ],
        );
    }

    #[test]
    fn relative_resource_ids_keep_the_original_resolution_base() {
        let canonical = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$id": "root.json",
            "type": "object",
            "properties": {"child": {"$ref": "child.json"}},
            "additionalProperties": false,
            "$defs": {"child": {
                "$id": "child.json",
                "type": "object",
                "properties": {"next": {"$ref": "#"}},
                "additionalProperties": false,
            }},
        });
        assert_projection(
            &canonical,
            &[
                json!({}),
                json!({"child": {"next": {}}}),
                json!({"child": {"next": {"extra": true}}}),
            ],
        );
    }

    #[test]
    fn draft201909_keeps_dynamic_ref_as_an_unevaluated_annotation() {
        for reference in ["#/missing", "http://127.0.0.1:1/never-retrieved.json"] {
            assert_projection(
                &json!({
                    "$schema": "https://json-schema.org/draft/2019-09/schema",
                    "type": "object", "$dynamicRef": reference,
                    "properties": {"amount": {"type": "integer"}},
                    "additionalProperties": false,
                }),
                &[json!({}), json!({"amount": 1}), json!({"amount": "bad"})],
            );
        }
    }

    #[test]
    fn draft4_exclusive_bounds_remain_valid_after_projection() {
        let canonical = json!({
            "$schema": "http://json-schema.org/draft-04/schema#", "type": "object",
            "properties": {"amount": {
                "type": "number", "minimum": 1, "exclusiveMinimum": true,
                "maximum": 3, "exclusiveMaximum": false,
            }},
            "required": ["amount"], "additionalProperties": false,
        });
        assert_projection(
            &canonical,
            &[
                json!({}),
                json!({"amount": 1}),
                json!({"amount": 2}),
                json!({"amount": 3}),
                json!({"amount": 4}),
            ],
        );
    }

    #[test]
    fn owner_bundled_resources_keep_legacy_bounds_and_recursive_scope() {
        for mut target in [
            json!({
                "$schema": "http://json-schema.org/draft-04/schema#", "type": "object",
                "properties": {"amount": {
                    "type": "number", "minimum": 1, "exclusiveMinimum": true,
                }}, "required": ["amount"], "additionalProperties": false,
            }),
            json!({
                "$schema": "https://json-schema.org/draft/2019-09/schema",
                "$recursiveAnchor": true, "type": "object",
                "properties": {
                    "amount": {"type": "integer", "minimum": 2},
                    "child": {"$recursiveRef": "#"},
                }, "required": ["amount"], "additionalProperties": false,
            }),
        ] {
            let uri = "https://example.test/owner-captured-business.json";
            let id = if target["$schema"] == "http://json-schema.org/draft-04/schema#" {
                "id"
            } else {
                "$id"
            };
            target[id] = json!(uri);
            // The outer metaschema validates bundled schema positions. Use a
            // Draft 4 container that accepts both the legacy boolean bounds and
            // the explicitly identified modern recursive resource. Putting a
            // Draft 4 boolean exclusiveMinimum under a modern $defs would make
            // the unchanged canonical document itself invalid in this engine.
            let canonical = json!({
                "$schema": "http://json-schema.org/draft-04/schema#", "type": "object",
                "$ref": uri, "definitions": {"captured": target},
            });
            let original = build_validator(&canonical).expect("valid owner-supplied bundle");
            let compiled = project(&canonical);
            let validator = build_validator(&compiled).unwrap();
            for value in [
                json!({}),
                json!({"amount": 1}),
                json!({"amount": 2}),
                json!({"amount": 2, "child": {"amount": 1}}),
                json!({"amount": 2, "child": {"amount": 2}}),
            ] {
                let valid = value.get("amount") == Some(&json!(2))
                    && (value.get("child").is_none()
                        || (id == "$id" && value["child"]["amount"] == 2));
                assert_eq!(
                    original.is_valid(&value),
                    valid,
                    "canonical: {target}, {value}"
                );
                assert_eq!(
                    validator.is_valid(&value),
                    valid,
                    "bundled dialect or recursive scope changed: {target}, {value}",
                );
            }
        }
    }

    #[tokio::test]
    async fn owner_captured_resources_are_frozen_without_host_retrieval() {
        let directory = tempfile::tempdir().expect("owner resource directory");
        let path = directory.path().join("business.json");
        let file_uri = format!("file://{}", path.display());
        let http_uri = "https://schema.example.test/business.json";
        let target = json!({"type": "object", "required": ["command"], "properties": {
            "command": {"type": "string"},
        }, "additionalProperties": false});
        std::fs::write(&path, target.to_string()).expect("write owner resource");
        // Capturing bytes is an explicit owner operation, outside compilation.
        // URI identities alone never trigger another read of this file.
        let captured: Value = serde_json::from_reader(std::fs::File::open(&path).unwrap()).unwrap();
        let mut file_resource = captured.clone();
        file_resource["$id"] = json!(file_uri);
        let mut http_resource = captured;
        http_resource["$id"] = json!(http_uri);
        let canonical = json!({"type": "object", "allOf": [
            {"$ref": file_uri}, {"$ref": http_uri},
        ], "$defs": {"file": file_resource, "http": http_resource}});
        let compiled = project(&canonical);
        let canonical_validator = super::super::compile_business_validator(&canonical).unwrap();
        // Mutating and removing the original has no effect on either artifact.
        std::fs::write(&path, r#"{"type":"object","required":["replacement"]}"#).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(canonical_validator.is_valid(&json!({"command": "status"})));
        assert!(!canonical_validator.is_valid(&json!({"command": 1})));
        for _ in 0..2 {
            let validator = build_validator(&compiled).expect("closed projection validates");
            assert!(validator.is_valid(&json!({"command": "status", "elevation_reason": "ask"})));
            assert!(!validator.is_valid(&json!({"command": 1})));
        }
    }

    #[test]
    fn uncaptured_file_and_network_resources_are_rejected_before_host_access() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("private.json");
        let marker = "local-content-must-not-leave-76fc114a";
        std::fs::write(&path, json!({"x-private-marker": marker}).to_string()).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        for uri in [
            format!("file://{}", path.display()),
            format!("http://{}/private.json", listener.local_addr().unwrap()),
            format!("https://{}/private.json", listener.local_addr().unwrap()),
        ] {
            let canonical = json!({"type": "object", "$ref": uri});
            // Catalog structure is observable without authorizing this resource.
            validate_declaration(&canonical).unwrap();
            let error = compile_model_schema(&canonical, true)
                .expect_err("URI is not resource-read authority");
            assert!(error.to_string().contains("does not fetch resources"));
            assert!(!error.to_string().contains(marker));
            assert!(
                matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
            );
        }
    }

    #[test]
    fn nested_recursive_resources_keep_unevaluated_item_reference_identity() {
        let canonical = json!({
            "$schema": "https://json-schema.org/draft/2019-09/schema",
            "type": "object", "required": ["value"], "additionalProperties": false,
            "properties": {"value": {
                "$id": "https://example.test/trees/extended", "$recursiveAnchor": true,
                "$ref": "./tree", "items": [true, true, {"type": "string"}],
                "$defs": {"tree": {
                    "$id": "./tree", "$recursiveAnchor": true, "type": "array",
                    "items": [{"type": "number"}, {
                        "$recursiveRef": "#", "unevaluatedItems": false,
                    }],
                }},
            }},
        });
        assert_projection(
            &canonical,
            &[
                json!({"value": [1, []]}),
                json!({"value": [1, [2, []], "outer"]}),
                json!({"value": [1, [2, [], "inner"], "outer"]}),
                json!({"value": [1, [2, [], true], "outer"]}),
                json!({"value": ["bad", []]}),
            ],
        );
    }

    #[test]
    fn unused_declarations_and_inactive_applicators_do_not_execute_references() {
        for dialect in [
            "http://json-schema.org/draft-04/schema#",
            "http://json-schema.org/draft-06/schema#",
            "http://json-schema.org/draft-07/schema#",
            "https://json-schema.org/draft/2019-09/schema",
            "https://json-schema.org/draft/2020-12/schema",
        ] {
            for keyword in [
                "definitions",
                "$defs",
                "contentSchema",
                "if",
                "then",
                "else",
                "additionalItems",
            ] {
                let mut canonical = json!({"$schema": dialect, "type": "object"});
                canonical[keyword] = if matches!(keyword, "definitions" | "$defs") {
                    json!({"unused": {"$ref": "#/missing"}})
                } else {
                    json!({"$ref": "#/missing"})
                };
                assert_projection(&canonical, &[json!({}), json!({"value": 1})]);
            }
            for items in [json!({}), json!(true), json!(false)] {
                if dialect.contains("draft-04") && items.is_boolean() {
                    continue;
                }
                let canonical = json!({
                    "$schema": dialect, "type": "object", "items": items,
                    "additionalItems": {"$ref": "#/missing"},
                });
                assert_projection(&canonical, &[json!({}), json!({"value": 1})]);
            }
        }
        for dialect in [
            "http://json-schema.org/draft-04/schema#",
            "http://json-schema.org/draft-06/schema#",
            "http://json-schema.org/draft-07/schema#",
        ] {
            assert_projection(
                &json!({"$schema": dialect, "type": "object", "dependentSchemas": {
                    "trigger": {"$ref": "#/missing"},
                }}),
                &[json!({}), json!({"trigger": true})],
            );
        }
    }

    #[test]
    fn if_without_branches_still_supplies_unevaluated_annotations() {
        for dialect in [
            "https://json-schema.org/draft/2019-09/schema",
            "https://json-schema.org/draft/2020-12/schema",
        ] {
            let conditional = json!({"if": {"patternProperties": {"foo": {"type": "string"}}}});
            for mut canonical in [conditional.clone(), json!({"allOf": [conditional]})] {
                canonical["$schema"] = json!(dialect);
                canonical["type"] = json!("object");
                canonical["unevaluatedProperties"] = json!(false);
                assert_projection(
                    &canonical,
                    &[
                        json!({}),
                        json!({"foo": "a"}),
                        json!({"foo": 1}),
                        json!({"extra": true}),
                    ],
                );
            }
            let invalid = json!({
                "$schema": dialect, "type": "object",
                "if": {"$ref": "#/missing"}, "unevaluatedProperties": false,
            });
            assert!(matches!(
                compile_business_validator(&invalid),
                Err(SchemaError::InvalidSchema(_))
            ));
        }
    }

    #[test]
    fn dynamic_paths_keep_overrides_declared_in_resource_definitions() {
        let canonical = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$id": "https://example.test/lists/main", "type": "object",
            "if": {"properties": {"kind": {"const": "numbers"}}, "required": ["kind"]},
            "then": {"$ref": "numbers"}, "else": {"$ref": "strings"},
            "$defs": {
                "base": {"$id": "base", "properties": {
                    "list": {"items": {"$dynamicRef": "#item"}},
                }, "$defs": {"default": {"$dynamicAnchor": "item"}}},
                "numbers": {"$id": "numbers", "$ref": "base", "$defs": {
                    "item": {"$dynamicAnchor": "item", "type": "number"},
                }},
                "strings": {"$id": "strings", "$ref": "base", "$defs": {
                    "item": {"$dynamicAnchor": "item", "type": "string"},
                }},
            },
        });
        assert_projection(
            &canonical,
            &[
                json!({"kind": "numbers", "list": [1.1]}),
                json!({"kind": "numbers", "list": ["bad"]}),
                json!({"kind": "strings", "list": ["yes"]}),
                json!({"kind": "strings", "list": [1.1]}),
            ],
        );
    }

    #[test]
    fn unused_external_declarations_do_not_authorize_host_resource_reads() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("unused.json");
        let marker = "inactive-resource-still-needs-owner-capture";
        std::fs::write(&path, json!({"x-private-marker": marker}).to_string()).unwrap();
        let canonical = json!({
            "type": "object", "properties": {"value": {"type": "integer"}},
            "$defs": {"unused": {"$ref": format!("file://{}", path.display())}},
        });
        // Registry discovery can resolve declarations before evaluation. An
        // inactive reference still cannot confer permission to retrieve bytes.
        let error = compile_model_schema(&canonical, true)
            .expect_err("uncaptured declaration must not read the host");
        assert!(error.to_string().contains("does not fetch resources"));
        assert!(!error.to_string().contains(marker));
    }

    #[test]
    fn owner_bundled_inactive_resources_are_not_executed_or_disclosed() {
        let uri = "file:///owner-captured/unused.json";
        let marker = "inactive-owner-bytes-do-not-enter-model-definition";
        let canonical = json!({
            "type": "object", "properties": {"value": {"type": "integer"}},
            "$defs": {
                "unused": {"$ref": uri},
                "captured": {"$id": uri, "required": ["not-required-by-root"],
                    "$ref": "#/missing", "x-owner-marker": marker},
            },
        });
        let original = build_validator(&canonical).unwrap();
        let model_schema = project(&canonical);
        assert!(!model_schema.to_string().contains(marker));
        let compiled = build_validator(&model_schema).unwrap();
        for value in [json!({}), json!({"value": 1}), json!({"value": "bad"})] {
            assert_eq!(compiled.is_valid(&value), original.is_valid(&value),);
        }
    }

    #[test]
    fn references_into_declarations_and_dynamic_anchors_remain_executable() {
        let canonical = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema", "type": "object",
            "properties": {"child": {"$dynamicRef": "#node"}},
            "$defs": {
                "unused": {"$ref": "#/missing"},
                "node": {"$dynamicAnchor": "node", "type": "object",
                    "properties": {"value": {"type": "integer"}},
                    "additionalProperties": false,
                },
            },
        });
        assert_projection(
            &canonical,
            &[
                json!({}),
                json!({"child": {"value": 1}}),
                json!({"child": {"value": "bad"}}),
            ],
        );
        for dialect in [
            "http://json-schema.org/draft-04/schema#",
            "http://json-schema.org/draft-06/schema#",
            "http://json-schema.org/draft-07/schema#",
            "https://json-schema.org/draft/2019-09/schema",
            "https://json-schema.org/draft/2020-12/schema",
        ] {
            // `dependencies` is still executed by the current validator in
            // modern dialects, and an explicit ref can use an inactive `then`.
            let canonical = json!({
                "$schema": dialect, "type": "object",
                "dependencies": {"trigger": {"$ref": "#/then"}},
                "then": {"required": ["needed"]},
                "definitions": {"unused": {"$ref": "#/missing"}},
            });
            assert_projection(
                &canonical,
                &[
                    json!({}),
                    json!({"trigger": true}),
                    json!({"trigger": true, "needed": true}),
                ],
            );
        }
    }

    #[test]
    fn malformed_reference_returns_schema_error() {
        let canonical = json!({"type": "object", "$ref": "#/missing"});
        assert!(matches!(
            compile_business_validator(&canonical),
            Err(SchemaError::InvalidSchema(_))
        ));
        let ignored_invalid_sibling = json!({
            "$schema": "http://json-schema.org/draft-07/schema#",
            "type": "object", "$ref": "#/definitions/body",
            "properties": [], "definitions": {"body": {"type": "object"}},
        });
        assert!(matches!(
            compile_model_schema(&ignored_invalid_sibling, true),
            Err(SchemaError::InvalidSchema(_)),
        ));
    }

    #[test]
    fn declaration_validation_checks_structure_without_retrieving_references() {
        for dialect in [
            "http://json-schema.org/draft-04/schema#",
            "http://json-schema.org/draft-06/schema#",
            "http://json-schema.org/draft-07/schema#",
            "https://json-schema.org/draft/2019-09/schema",
            "https://json-schema.org/draft/2020-12/schema",
        ] {
            let mut schema = json!({
                "$schema": dialect, "type": "object",
                "$ref": "http://127.0.0.1:1/never-fetched.json",
            });
            validate_declaration(&schema).expect("structure does not retrieve external references");
            schema["properties"] = json!([]);
            assert!(validate_declaration(&schema).is_err());
        }
    }
}
