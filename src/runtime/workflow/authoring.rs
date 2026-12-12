//! Inert candidate analysis using the compiler's control-flow, lexical-reference
//! and structural compatibility proofs. This module cannot construct a program.
use super::expressions::{InferenceError, Schema, SchemaBudget, SchemaInference};
use super::{
    BTreeMap, SchemaMap, Value, WorkflowBlock, WorkflowCompileError, WorkflowCompilePolicy,
    WorkflowDefinition, WorkflowNodeDefinition, WorkflowPredicate, WorkflowValue, control_flow,
    validate_root_schema, validate_workflow_schema,
};
use serde::Serialize;
use std::borrow::Cow;
use std::collections::BTreeSet;

pub use rustx_workflow::nav::{
    WorkflowAnalysisQuery, WorkflowBlockStep, WorkflowCandidateAnalysis, WorkflowConsumerAddress,
    WorkflowConsumerField, WorkflowExpressionStep, WorkflowNodeAddress, WorkflowOutputDeclaration,
    WorkflowReferenceAvailability, WorkflowReferenceChoice, WorkflowReferenceCompatibility,
    block_at,
};
pub use rustx_workflow::selections::{WorkflowModelPolicy, WorkflowToolSelector};
#[cfg(test)]
mod tests;

pub const MAX_ANALYSIS_BYTES: usize = 256 * 1024;
pub const MAX_ANALYSIS_CHOICES: usize = 256;
pub const MAX_ANALYSIS_VISITS: usize = 2048;

/// The same declared/derived contract the compiler commits after each producer.
/// No binding, dependency or readiness is implied by a declaration.
/// # Errors
/// Rejects an unsupported or incomplete closed-schema declaration.
pub fn declared_output(
    node: &WorkflowNodeDefinition,
) -> Result<Option<Value>, WorkflowCompileError> {
    let schema = match node {
        WorkflowNodeDefinition::ReadContent { .. } => super::content::page_schema(),
        WorkflowNodeDefinition::Template { .. } => super::transform::text_schema(),
        WorkflowNodeDefinition::Code { outputs, .. } => super::code::output_schema(outputs)?,
        WorkflowNodeDefinition::Classifier { .. } => super::transform::classifier_result_schema(),
        WorkflowNodeDefinition::Aggregate { groups, grouped } => {
            super::transform::validate_groups(groups, *grouped)?;
            super::transform::aggregate_schema(groups, *grouped)?
        }
        WorkflowNodeDefinition::List { .. } => return Ok(None),
        WorkflowNodeDefinition::Model { output, .. } => {
            super::validate_model_output(output, "candidate")?;
            output.schema()
        }
        WorkflowNodeDefinition::Agent { output, routes, .. } => {
            super::validate_agent_output(output, routes, "candidate")?;
            super::agent_value_schema(output, routes)
        }
        WorkflowNodeDefinition::Tool {
            selector, result, ..
        } => {
            let result = super::tool::typed_result(selector, result);
            let schema = super::tool::tool_result_schema(&result);
            validate_workflow_schema(&schema, "result")?;
            schema
        }
        WorkflowNodeDefinition::Review { actions, .. } => super::review::result_schema(actions),
        WorkflowNodeDefinition::Loop { loop_variables, .. } => {
            super::loop_variables_schema(loop_variables)
        }
        WorkflowNodeDefinition::Iteration {
            output,
            error_handle_mode,
            flatten_output,
            body,
            ..
        } => super::execution::iteration_result_schema(
            produced(output, body).as_ref(),
            *error_handle_mode,
            *flatten_output,
        ),
        WorkflowNodeDefinition::Start {}
        | WorkflowNodeDefinition::Branch { .. }
        | WorkflowNodeDefinition::Return { .. }
        | WorkflowNodeDefinition::LoopEnd {}
        | WorkflowNodeDefinition::Assigner { .. } => {
            return Ok(None);
        }
    };
    Ok(Some(schema))
}

/// What an Iteration's rounds produce, when its output names a field of a
/// body node; the compiler also resolves other variables of the body scope.
fn produced(output: &WorkflowValue, body: &WorkflowBlock) -> Option<Value> {
    let WorkflowValue::Reference { path } = output else {
        return None;
    };
    let (producer, fields) = path.split_first()?;
    let mut schema = declared_output(body.nodes.get(producer)?).ok()??;
    for field in fields {
        schema = schema.get("properties")?.get(field)?.clone();
    }
    Some(schema)
}

/// Validate candidate traversal independently of whether the graph is finished.
/// # Errors
/// Rejects aggregate executable bytes, block depth or node count over native bounds.
pub fn validate_candidate(
    definition: &WorkflowDefinition,
    policy: WorkflowCompilePolicy,
) -> Result<(), &'static str> {
    super::compiler::validate_graph_capacity(&definition.block, policy)
        .map_err(|_| "candidate exceeds native compiler graph capacity")?;
    if !rustx_bounded_file::json_fits(definition, super::MAX_WORKFLOW_BYTES) {
        return Err("executable candidate exceeds 16 MiB");
    }
    Ok(())
}

/// The position of a Model message variable, whichever one is selected.
static UNSET_REFERENCE: WorkflowValue = WorkflowValue::Reference { path: Vec::new() };
/// A Loop's break condition before its first comparison.
static NO_CONDITION: WorkflowPredicate = WorkflowPredicate::And {
    predicates: Vec::new(),
};

#[derive(Clone, Copy)]
enum Expression<'a> {
    Value(&'a WorkflowValue),
    Predicate(&'a WorkflowPredicate),
}
struct Consumer<'a> {
    expression: Expression<'a>,
    expected: Option<Cow<'a, Value>>,
    necessary: NecessaryCondition,
    /// Read in the node's body after a round, not where the node is.
    result_scope: bool,
    arrays: Vec<ArrayContext<'a>>,
}

struct ArrayContext<'a> {
    item: &'a WorkflowValue,
    /// The selected slot is a hole; unchanged siblings are inferred once.
    siblings: Option<Vec<Schema<'a>>>,
}

struct ChoiceInference<'a> {
    schemas: SchemaInference<'a>,
    arrays: BTreeMap<usize, (WorkflowReferenceCompatibility, Option<String>)>,
    destinations: BTreeMap<usize, WorkflowReferenceCompatibility>,
}

#[derive(Clone, Copy)]
enum NecessaryCondition {
    None,
    ToolArgumentsObject,
    NumberOrString,
    EqualityOperand,
    ForbiddenField,
}

#[derive(Clone, Copy)]
enum DestinationContract<'a> {
    Unknown,
    Complete(&'a Value),
    ToolArgumentsObject,
    NumberOrString,
    Equality(Option<&'a Value>),
    ForbiddenField,
}

#[derive(Clone, Copy)]
struct ConsumerContract<'a> {
    destination: DestinationContract<'a>,
    arrays: &'a [ArrayContext<'a>],
    selected: Option<&'a WorkflowValue>,
}

fn necessary_condition(
    node: &WorkflowNodeDefinition,
    field: &WorkflowConsumerField,
) -> NecessaryCondition {
    match (node, field) {
        (WorkflowNodeDefinition::Tool { .. }, WorkflowConsumerField::Arguments) => {
            NecessaryCondition::ToolArgumentsObject
        }
        (WorkflowNodeDefinition::Classifier { .. }, WorkflowConsumerField::TransformInput)
        | (WorkflowNodeDefinition::List { .. }, WorkflowConsumerField::ListExtract) => {
            NecessaryCondition::NumberOrString
        }
        _ => NecessaryCondition::None,
    }
}

fn consumer<'a>(
    block: &'a WorkflowBlock,
    address: &WorkflowConsumerAddress,
) -> Option<Consumer<'a>> {
    use rustx_workflow::definition::WorkflowNodeDefinition as N;
    use rustx_workflow::nav::WorkflowConsumerField as F;
    let node = block.nodes.get(&address.address.node)?;
    let typed = |value, schema| (Expression::Value(value), Some(Cow::Owned(schema)), false);
    let (expression, expected, result_scope) = match (node, &address.field) {
        // The template editor queries the input scope before inserting a
        // binding. It uses the same consumer contract as an existing input.
        (N::Template { variables, .. }, F::TemplateVariable { name }) => (
            Expression::Value(variables.get(name).unwrap_or(&UNSET_REFERENCE)),
            None,
            false,
        ),
        (N::Code { variables, .. }, F::CodeVariable { name }) => {
            (Expression::Value(variables.get(name)?), None, false)
        }
        (N::ReadContent { source, .. }, F::TransformInput) => {
            typed(source, super::content::schema())
        }
        (N::ReadContent { offset, .. }, F::ContentOffset) => {
            typed(offset, serde_json::json!({"type":"integer"}))
        }
        (N::List { input, .. }, F::TransformInput)
        | (
            N::Iteration {
                iterator: input, ..
            },
            F::IterationIterator,
        ) => (
            Expression::Value(input),
            Some(Cow::Owned(serde_json::json!({"type":"array"}))),
            false,
        ),
        (N::Classifier { input, .. }, F::TransformInput) => (Expression::Value(input), None, false),
        (N::Classifier { classes, .. }, F::ClassifierClass { index }) => {
            classes.get(*index as usize)?;
            (Expression::Value(&UNSET_REFERENCE), None, false)
        }
        (N::Aggregate { groups, .. }, F::AggregateVariable { group, index }) => {
            let group = groups.get(*group as usize)?;
            if *index as usize > group.variables.len() {
                return None;
            }
            (
                Expression::Value(&UNSET_REFERENCE),
                group.output_type.map(|kind| Cow::Owned(kind.schema())),
                false,
            )
        }
        (N::Model { messages, .. }, F::Message { index }) => {
            messages.get(*index as usize)?;
            (Expression::Value(&UNSET_REFERENCE), None, false)
        }
        (N::List { .. }, F::ListExtract | F::ListFilterValue)
        | (N::Classifier { .. }, F::ClassifierInstruction)
        | (N::Agent { .. }, F::Task)
        | (N::Review { .. }, F::ReviewContent)
        | (N::Return { .. }, F::ReturnOutput) => (Expression::Value(&UNSET_REFERENCE), None, false),
        (N::Tool { arguments, .. }, F::Arguments) => (Expression::Value(arguments), None, false),
        (N::Branch { cases }, F::Condition { case_id } | F::ConditionVariable { case_id }) => (
            Expression::Predicate(&cases.iter().find(|case| &case.id == case_id)?.condition),
            None,
            false,
        ),
        (N::Loop { loop_variables, .. }, F::LoopVariable { index }) => {
            let variable = loop_variables.get(*index as usize)?;
            (
                Expression::Value(&variable.value),
                Some(Cow::Owned(variable.var_type.schema())),
                false,
            )
        }
        (
            N::Loop {
                break_condition, ..
            },
            F::BreakCondition | F::BreakConditionVariable,
        ) => (
            Expression::Predicate(break_condition.as_ref().unwrap_or(&NO_CONDITION)),
            None,
            true,
        ),
        (N::Iteration { output, .. }, F::IterationOutput) => {
            (Expression::Value(output), None, true)
        }
        (N::Assigner { items }, F::AssignerValue { index }) => {
            let item = items.get(*index as usize)?;
            (
                Expression::Value(item.value.as_ref().unwrap_or(&UNSET_REFERENCE)),
                None,
                false,
            )
        }
        _ => return None,
    };
    Some(Consumer {
        expression,
        expected: expected.filter(|schema| validate_workflow_schema(schema, "expected").is_ok()),
        necessary: necessary_condition(node, &address.field),
        result_scope,
        arrays: Vec::new(),
    })
}

fn position<'a>(
    mut current: Consumer<'a>,
    path: &[WorkflowExpressionStep],
    inference: &mut SchemaInference<'a>,
) -> Option<Consumer<'a>> {
    use rustx_workflow::nav::WorkflowExpressionStep as S;
    for step in path {
        // No descendant can repair a field forbidden by an enclosing contract.
        if !matches!(current.necessary, NecessaryCondition::ForbiddenField) {
            current.necessary = NecessaryCondition::None;
        }
        current.expression = match (current.expression, step) {
            (Expression::Value(WorkflowValue::Object { fields }), S::Field { key }) => {
                if current
                    .expected
                    .as_ref()
                    .is_some_and(|schema| super::schema_forbids_property(schema, key))
                {
                    current.necessary = NecessaryCondition::ForbiddenField;
                }
                current.expected = current.expected.and_then(|schema| match schema {
                    Cow::Borrowed(schema) => schema.get("properties")?.get(key).map(Cow::Borrowed),
                    Cow::Owned(schema) => {
                        schema.get("properties")?.get(key).cloned().map(Cow::Owned)
                    }
                });
                Expression::Value(fields.get(key)?)
            }
            (Expression::Value(WorkflowValue::Array { items }), S::Item { index }) => {
                let index = *index as usize;
                let item = items.get(index)?;
                let siblings = inference.siblings(items, index).ok();
                current.arrays.push(ArrayContext { item, siblings });
                current.expected = current.expected.and_then(|schema| match schema {
                    Cow::Borrowed(schema) => schema.get("items").map(Cow::Borrowed),
                    Cow::Owned(schema) => schema.get("items").cloned().map(Cow::Owned),
                });
                Expression::Value(item)
            }
            (Expression::Value(WorkflowValue::Template { parts }), S::Item { index }) => {
                current.expected = None;
                Expression::Value(parts.get(*index as usize)?)
            }
            (Expression::Predicate(predicate), step) => {
                position_predicate(predicate, step, &mut current, inference)?
            }
            _ => return None,
        };
    }
    matches!(current.expression, Expression::Value(_)).then_some(current)
}

/// Predicate operand expectations are independent of structural value traversal.
fn position_predicate<'a>(
    predicate: &'a WorkflowPredicate,
    step: &WorkflowExpressionStep,
    current: &mut Consumer<'a>,
    inference: &mut SchemaInference<'a>,
) -> Option<Expression<'a>> {
    use rustx_workflow::nav::WorkflowExpressionStep as S;
    Some(match (Expression::Predicate(predicate), step) {
        (Expression::Predicate(WorkflowPredicate::Boolean { value }), S::Value) => {
            current.expected = Some(Cow::Owned(serde_json::json!({"type":"boolean"})));
            Expression::Value(value)
        }
        (
            Expression::Predicate(
                WorkflowPredicate::Equal { left, right }
                | WorkflowPredicate::NotEqual { left, right },
            ),
            S::Left | S::Right,
        ) => {
            let (selected, other) = if matches!(step, S::Left) {
                (left, right)
            } else {
                (right, left)
            };
            let kind = super::expressions::intrinsic_value_type(other)
                .map(str::to_owned)
                .or_else(|| match other {
                    WorkflowValue::Reference { path } => inference
                        .resolve(path)
                        .ok()
                        .and_then(|schema| super::schema_type(schema).map(str::to_owned)),
                    _ => None,
                });
            current.expected = kind.map(|kind| {
                Cow::Owned(serde_json::json!({"type":if kind=="integer" {"number"}else{&kind}}))
            });
            current.necessary = NecessaryCondition::EqualityOperand;
            Expression::Value(selected)
        }
        (
            Expression::Predicate(
                WorkflowPredicate::Greater { left, right }
                | WorkflowPredicate::GreaterEqual { left, right }
                | WorkflowPredicate::Less { left, right }
                | WorkflowPredicate::LessEqual { left, right },
            ),
            S::Left | S::Right,
        ) => {
            current.expected = Some(Cow::Owned(serde_json::json!({"type":"number"})));
            current.necessary = NecessaryCondition::None;
            Expression::Value(if matches!(step, S::Left) { left } else { right })
        }
        (
            Expression::Predicate(
                WorkflowPredicate::Contains { left, right }
                | WorkflowPredicate::NotContains { left, right },
            ),
            S::Left | S::Right,
        ) => {
            current.expected = if matches!(step, S::Left) {
                None
            } else {
                containment_item_schema(left, inference)
            };
            Expression::Value(if matches!(step, S::Left) { left } else { right })
        }
        (
            Expression::Predicate(
                WorkflowPredicate::StartsWith { left, right }
                | WorkflowPredicate::EndsWith { left, right },
            ),
            S::Left | S::Right,
        ) => {
            current.expected = Some(Cow::Owned(serde_json::json!({"type":"string"})));
            Expression::Value(if matches!(step, S::Left) { left } else { right })
        }
        (
            Expression::Predicate(
                WorkflowPredicate::Empty { value } | WorkflowPredicate::NotEmpty { value },
            ),
            S::Value,
        ) => {
            current.expected = None;
            Expression::Value(value)
        }
        (Expression::Predicate(WorkflowPredicate::Not { predicate }), S::Predicate) => {
            Expression::Predicate(predicate)
        }
        (
            Expression::Predicate(
                WorkflowPredicate::And { predicates } | WorkflowPredicate::Or { predicates },
            ),
            S::PredicateAt { index },
        ) => Expression::Predicate(predicates.get(*index as usize)?),
        _ => return None,
    })
}

fn containment_item_schema<'a>(
    left: &WorkflowValue,
    inference: &mut SchemaInference<'a>,
) -> Option<Cow<'a, Value>> {
    match left {
        WorkflowValue::Reference { path } => inference
            .resolve(path)
            .ok()
            .map(|schema| {
                if super::schema_type(schema) == Some("array") {
                    let item = schema.get("items").cloned().unwrap_or(Value::Null);
                    if super::schema_type(&item) == Some("integer") {
                        serde_json::json!({"type":"number"})
                    } else {
                        item
                    }
                } else {
                    serde_json::json!({"type":"string"})
                }
            })
            .map(Cow::Owned),
        _ => None,
    }
}

/// Shared native lexical proof, independent of unfinished bindings/instructions.
fn entry_scopes(
    block: &WorkflowBlock,
    policy: WorkflowCompilePolicy,
    declarations: &SchemaMap,
    base: &SchemaMap,
) -> Option<BTreeMap<String, SchemaMap>> {
    let flow = control_flow(block, policy).ok()?;
    // A Return cannot be a predecessor even in an unfinished candidate.
    if block.nodes.iter().any(|(id, node)| {
        matches!(node, WorkflowNodeDefinition::Return { .. }) && !flow.outgoing[id].is_empty()
    }) {
        return None;
    }
    let mut after = BTreeMap::new();
    let mut before = BTreeMap::new();
    for id in flow.topological {
        let scope = if matches!(block.nodes[&id], WorkflowNodeDefinition::Aggregate { .. }) {
            flow.scopes.potential_scope(&id, &after, base)
        } else {
            flow.scopes.scope(&id, &after, base)
        };
        // Unknown args and producer contracts retain their independent
        // presence facts through the compiler's native intersection.
        let next = declarations
            .0
            .get(&id)
            .map_or_else(|| scope.clone(), |_| scope.with_prefix(&id, &Value::Null));
        after.insert(id.clone(), next);
        before.insert(id, scope);
    }
    Some(before)
}

struct Budget {
    remaining: usize,
    truncated: bool,
}
impl Budget {
    fn admit(&mut self, value: &impl Serialize) -> bool {
        let bytes = serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len() + 1);
        if bytes > self.remaining {
            self.truncated = true;
            return false;
        }
        self.remaining -= bytes;
        true
    }
}

fn destination_compatibility(
    schema: Option<&Value>,
    contract: DestinationContract<'_>,
    inference: &mut SchemaInference<'_>,
) -> WorkflowReferenceCompatibility {
    use rustx_workflow::nav::WorkflowReferenceCompatibility as C;
    match (schema, contract) {
        (_, DestinationContract::ForbiddenField) => C::Incompatible,
        (Some(actual), DestinationContract::NumberOrString) => {
            let string = serde_json::json!({"type":"string"});
            let number = serde_json::json!({"type":"number"});
            match inference.compatible(actual, &string) {
                Ok(true) => C::Compatible,
                Ok(false) => match inference.compatible(actual, &number) {
                    Ok(true) => C::Compatible,
                    Ok(false) => C::Incompatible,
                    Err(_) => C::Unknown,
                },
                Err(_) => C::Unknown,
            }
        }
        (actual, DestinationContract::Equality(other)) => {
            let actual = actual.and_then(super::schema_type);
            let other = other.and_then(super::schema_type);
            if actual.is_some_and(|kind| !super::expressions::equality_type_supported(kind))
                || other.is_some_and(|kind| !super::expressions::equality_type_supported(kind))
            {
                C::Incompatible
            } else if actual.is_some() && other.is_some() {
                if super::expressions::equality_types_compatible(actual, other) {
                    C::Compatible
                } else {
                    C::Incompatible
                }
            } else {
                C::Unknown
            }
        }
        (Some(actual), DestinationContract::ToolArgumentsObject)
            if super::validate_tool_arguments_root(actual).is_err() =>
        {
            C::Incompatible
        }
        (Some(actual), DestinationContract::Complete(expected)) => {
            match inference.compatible(actual, expected) {
                Ok(true) => C::Compatible,
                Ok(false) => C::Incompatible,
                Err(_) => C::Unknown,
            }
        }
        _ => C::Unknown,
    }
}

fn array_compatibility<'a>(
    contract: ConsumerContract<'a>,
    schema: Option<&'a Value>,
    inference: &mut SchemaInference<'a>,
) -> (WorkflowReferenceCompatibility, Option<String>) {
    use rustx_workflow::nav::WorkflowReferenceCompatibility as C;
    if contract.arrays.is_empty() {
        return (C::Compatible, None);
    }
    let unknown = || {
        (
            C::Unknown,
            Some(
                "array construction compatibility is unknown until element schemas are known"
                    .into(),
            ),
        )
    };
    let (Some(schema), Some(selected)) = (schema, contract.selected) else {
        return unknown();
    };
    let Ok(schema) = inference.borrowed(schema) else {
        return unknown();
    };
    let mut incomplete = false;
    for context in contract.arrays {
        let Some(siblings) = &context.siblings else {
            incomplete = true;
            continue;
        };
        let Ok(item) = inference.infer(context.item, 0, Some((selected, &schema))) else {
            incomplete = true;
            continue;
        };
        if let Err(error) = inference.prove_replacement(siblings, item) {
            if matches!(error, InferenceError::Budget) {
                incomplete = true;
            } else {
                return (C::Incompatible, Some(error.to_string()));
            }
        }
    }
    if incomplete {
        unknown()
    } else {
        (C::Compatible, None)
    }
}

fn choice<'a>(
    path: Vec<String>,
    scope: Option<&SchemaMap>,
    contract: ConsumerContract<'a>,
    owners: &BTreeMap<String, Vec<WorkflowBlockStep>>,
    invalid_consumer: bool,
    inference: &mut ChoiceInference<'a>,
) -> WorkflowReferenceChoice {
    use rustx_workflow::nav::WorkflowReferenceAvailability as A;
    use rustx_workflow::nav::WorkflowReferenceCompatibility as C;
    let declarations = inference.schemas.declarations;
    let resolution = inference.schemas.resolve(&path);
    let resolution_pending = matches!(resolution, Err(InferenceError::Budget));
    let declared = resolution.ok();
    let proven = scope
        .filter(|scope| {
            path.first()
                .is_some_and(|producer| scope.0.contains_key(producer))
        })
        .and(declared);
    let producer_schema = path.first().and_then(|key| declarations.0.get(key));
    // Declarations have already been validated or derived by declared_output.
    // Only Null is unknown; aggregate schemas may exceed authored depth bounds.
    let known_schema = producer_schema.is_some_and(|schema| !schema.is_null());
    let outside_scope = scope.is_some_and(|scope| {
        path.first()
            .is_none_or(|producer| !scope.0.contains_key(producer))
    });
    let availability = if invalid_consumer
        || producer_schema.is_none()
        || outside_scope
        || (known_schema && declared.is_none() && !resolution_pending)
    {
        A::Unavailable
    } else if proven.is_some() {
        A::Available
    } else if resolution_pending || !known_schema {
        A::Pending
    } else if scope.is_some() {
        A::Unavailable
    } else {
        A::Pending
    };
    let schema = proven.or(declared).filter(|schema| !schema.is_null());
    let key = schema.map(|schema| std::ptr::from_ref(schema) as usize);
    let destination_compatibility =
        if let Some(cached) = key.and_then(|key| inference.destinations.get(&key)) {
            *cached
        } else {
            let result =
                destination_compatibility(schema, contract.destination, &mut inference.schemas);
            if let Some(key) = key {
                inference.destinations.insert(key, result);
            }
            result
        };
    let (array_compatibility, array_diagnostic) = if destination_compatibility == C::Incompatible {
        (C::Compatible, None)
    } else if let Some(cached) = key.and_then(|key| inference.arrays.get(&key)) {
        cached.clone()
    } else {
        let result = array_compatibility(contract, schema, &mut inference.schemas);
        if let Some(key) = key {
            inference.arrays.insert(key, result.clone());
        }
        result
    };
    let compatibility = match (destination_compatibility, array_compatibility) {
        (C::Incompatible, _) | (_, C::Incompatible) => C::Incompatible,
        (_, C::Unknown) => C::Unknown,
        (destination, _) => destination,
    };
    let diagnostic = if matches!(contract.destination, DestinationContract::ForbiddenField) {
        Some("destination schema forbids this field (additionalProperties: false)".into())
    } else if array_compatibility == C::Incompatible {
        array_diagnostic
    } else if compatibility == C::Incompatible {
        Some("reference cannot satisfy this consumer's native type constraints".into())
    } else if inference.schemas.budget.exhausted && compatibility == C::Unknown {
        Some("analysis schema inference budget exhausted; compatibility is unknown".into())
    } else if availability == A::Available && array_compatibility == C::Unknown {
        array_diagnostic
    } else {
        match availability {
        A::Pending if !known_schema => Some("reference schema is incomplete; type compatibility is unknown".into()),
        A::Pending => Some("lexical availability is pending until the candidate's control flow and input contracts can be proven".into()),
        A::Unavailable => Some("reference is unavailable at this exact consumer position, or traverses an optional/unsupported field".into()),
        A::Available => None,
    }
    };
    let producer = path.first().and_then(|key| {
        Some(WorkflowNodeAddress {
            block: owners.get(key)?.clone(),
            node: key.clone(),
        })
    });
    WorkflowReferenceChoice {
        producer,
        path,
        schema: schema.and_then(|schema| inference.schemas.copy(schema).ok()),
        availability,
        compatibility,
        diagnostic,
    }
}

/// Analyze one already bounded candidate. Output contracts remain visible when
/// instructions, bindings or graph construction are incomplete. No program is
/// compiled, admitted, prepared or executed here.
/// # Errors
/// Rejects requests outside the finite request envelope.
pub fn analyze(
    definition: &WorkflowDefinition,
    query: Option<&WorkflowAnalysisQuery>,
    title_matches: &BTreeSet<WorkflowNodeAddress>,
) -> Result<WorkflowCandidateAnalysis, &'static str> {
    analyze_with_policy(
        definition,
        query,
        title_matches,
        WorkflowCompilePolicy::default(),
    )
}

/// Analyze a partial candidate under the same capacity as its resource owner.
/// # Errors
/// Rejects requests outside the analysis envelope or deployment capacity.
pub fn analyze_with_policy(
    definition: &WorkflowDefinition,
    query: Option<&WorkflowAnalysisQuery>,
    title_matches: &BTreeSet<WorkflowNodeAddress>,
    policy: WorkflowCompilePolicy,
) -> Result<WorkflowCandidateAnalysis, &'static str> {
    analyze_with_schema_budget(
        definition,
        query,
        title_matches,
        policy,
        SchemaBudget::default(),
    )
}

fn analyze_with_schema_budget(
    definition: &WorkflowDefinition,
    query: Option<&WorkflowAnalysisQuery>,
    title_matches: &BTreeSet<WorkflowNodeAddress>,
    policy: WorkflowCompilePolicy,
    schema_budget: SchemaBudget,
) -> Result<WorkflowCandidateAnalysis, &'static str> {
    validate_candidate(definition, policy)?;
    if let Some(query) = query {
        query.validate()?;
        if query.consumer.address.block.len() > policy.block_depth {
            return Err("analysis address exceeds compiler block depth");
        }
    }
    let mut analysis = WorkflowCandidateAnalysis {
        outputs: Vec::new(),
        references: Vec::new(),
        selected: None,
        diagnostic: None,
        incomplete: false,
        truncated: false,
    };
    let mut budget = Budget {
        remaining: MAX_ANALYSIS_BYTES - 4096,
        truncated: false,
    };
    if let Some(query) = query {
        analyze_query(
            definition,
            query,
            title_matches,
            &mut analysis,
            &mut budget,
            policy,
            schema_budget,
        );
    }
    let input = if validate_root_schema(&definition.block.input, "input").is_ok() {
        &definition.block.input
    } else {
        &Value::Null
    };
    collect_outputs(
        &definition.block,
        policy,
        &mut Vec::new(),
        &mut SchemaMap::from_schema(input),
        &mut analysis,
        &mut budget,
    );
    analysis.truncated = budget.truncated;
    analysis.incomplete |=
        analysis.truncated || analysis.outputs.iter().any(|o| o.schema.is_none());
    Ok(analysis)
}

fn collect_outputs(
    block: &WorkflowBlock,
    policy: WorkflowCompilePolicy,
    path: &mut Vec<WorkflowBlockStep>,
    declarations: &mut SchemaMap,
    analysis: &mut WorkflowCandidateAnalysis,
    budget: &mut Budget,
) {
    let declared = declare(block, declarations, policy);
    for (id, node) in &block.nodes {
        let Some(schema) = declared.get(id) else {
            continue;
        };
        let declaration = WorkflowOutputDeclaration {
            producer: WorkflowNodeAddress {
                block: path.clone(),
                node: id.clone(),
            },
            schema: (!schema.is_null()).then(|| schema.clone()),
            diagnostic: schema.is_null().then(|| "output declaration is incomplete or violates the closed Workflow schema contract".into()),
        };
        if budget.admit(&declaration) {
            analysis.outputs.push(declaration);
        }
        if let Some((body, entry)) = container(node, declarations) {
            let mut inside = declarations.with_prefix(id, &entry);
            path.push(WorkflowBlockStep { node: id.clone() });
            collect_outputs(body, policy, path, &mut inside, analysis, budget);
            path.pop();
        }
    }
}

/// Add the declarations of `block`'s nodes, returning each declared node's
/// schema (`Null` when incomplete). An Iteration whose output is its own
/// `item` or `index` is typed from its iterator, as the compiler types it.
fn declare(
    block: &WorkflowBlock,
    declarations: &mut SchemaMap,
    policy: WorkflowCompilePolicy,
) -> BTreeMap<String, Value> {
    let mut declared = BTreeMap::new();
    for (id, node) in &block.nodes {
        match declared_output(node) {
            Ok(Some(schema)) => {
                declared.insert(id.clone(), schema);
            }
            Err(_) => {
                declared.insert(id.clone(), Value::Null);
            }
            Ok(None) => {}
        }
    }
    declarations.0.extend(declared.clone());
    let order = control_flow(block, policy).map_or_else(
        |_| block.nodes.keys().cloned().collect(),
        |flow| flow.topological,
    );
    for id in order {
        let node = &block.nodes[&id];
        if let WorkflowNodeDefinition::List {
            input,
            filter,
            sort,
            ..
        } = node
        {
            let schema = super::value_schema(input, declarations, &id, 0)
                .ok()
                .and_then(|array| {
                    super::transform::list_schema(&array, filter.as_ref(), sort.as_ref()).ok()
                })
                .unwrap_or(Value::Null);
            declarations.0.insert(id.clone(), schema.clone());
            declared.insert(id.clone(), schema);
        }
        if let WorkflowNodeDefinition::Iteration {
            output,
            error_handle_mode,
            flatten_output,
            ..
        } = node
            && let Some((body, entry)) = container(node, declarations)
        {
            let mut inside = declarations.with_prefix(&id, &entry);
            declare(body, &mut inside, policy);
            let produced = super::value_schema(output, &inside, &id, 0).ok();
            let schema = super::execution::iteration_result_schema(
                produced.as_ref(),
                *error_handle_mode,
                *flatten_output,
            );
            declarations.0.insert(id.clone(), schema.clone());
            declared.insert(id, schema);
        }
    }
    declared
}

/// A container's body and what its ID names inside it: a Loop's variables,
/// or an Iteration's `item` and `index` (`Null` while its iterator's items
/// are unknown).
fn container<'a>(
    node: &'a WorkflowNodeDefinition,
    declarations: &SchemaMap,
) -> Option<(&'a WorkflowBlock, Value)> {
    match node {
        WorkflowNodeDefinition::Loop {
            loop_variables,
            body,
            ..
        } => Some((body, super::loop_variables_schema(loop_variables))),
        WorkflowNodeDefinition::Iteration { iterator, body, .. } => {
            let item = match iterator {
                WorkflowValue::Reference { path } => {
                    path.split_first().and_then(|(producer, fields)| {
                        fields
                            .iter()
                            .try_fold(declarations.0.get(producer)?, |schema, field| {
                                schema.get("properties")?.get(field)
                            })?
                            .get("items")
                            .cloned()
                    })
                }
                _ => None,
            };
            Some((
                body,
                item.map_or(Value::Null, |item| {
                    serde_json::json!({
                        "type": "object",
                        "properties": {"item": item, "index": {"type": "integer"}},
                        "required": ["item", "index"],
                        "additionalProperties": false,
                    })
                }),
            ))
        }
        _ => None,
    }
}

/// What one block sees: the declarations of every variable around it and
/// of its own nodes, where each is declared, and each node's entry scope.
struct BlockContext<'a> {
    block: &'a WorkflowBlock,
    declarations: SchemaMap,
    /// The block of each producer; `args` has none.
    owners: BTreeMap<String, Vec<WorkflowBlockStep>>,
    scopes: Option<BTreeMap<String, SchemaMap>>,
    /// What is in scope where the block starts.
    base: Option<SchemaMap>,
}

/// As the compiler: a body starts from the scope at its container, where
/// the container's ID names its own variables (a Loop's variables, an
/// Iteration's `item` and `index`).
fn block_context<'a>(
    definition: &'a WorkflowDefinition,
    path: &[WorkflowBlockStep],
    policy: WorkflowCompilePolicy,
) -> Option<BlockContext<'a>> {
    let root = &definition.block;
    let input = if validate_root_schema(&root.input, "input").is_ok() {
        &root.input
    } else {
        &Value::Null
    };
    let mut declarations = SchemaMap::from_schema(input);
    let mut owners = BTreeMap::new();
    let mut base = Some(SchemaMap::from_schema(&Value::Null));
    let mut block = root;
    let mut at = Vec::new();
    for step in path.iter().chain(std::iter::once(&WorkflowBlockStep {
        node: String::new(),
    })) {
        for id in block.nodes.keys() {
            owners.insert(id.clone(), at.clone());
        }
        declare(block, &mut declarations, policy);
        let scopes = base
            .as_ref()
            .and_then(|base| entry_scopes(block, policy, &declarations, base));
        if at.len() == path.len() {
            return Some(BlockContext {
                block,
                declarations,
                owners,
                scopes,
                base,
            });
        }
        let (body, entry) = container(block.nodes.get(&step.node)?, &declarations)?;
        base = scopes
            .and_then(|mut scopes| scopes.remove(&step.node))
            .map(|scope| scope.with_prefix(&step.node, &Value::Null));
        declarations.0.insert(step.node.clone(), entry);
        at.push(step.clone());
        block = body;
    }
    None
}

#[allow(clippy::too_many_lines)]
fn analyze_query(
    definition: &WorkflowDefinition,
    query: &WorkflowAnalysisQuery,
    title_matches: &BTreeSet<WorkflowNodeAddress>,
    analysis: &mut WorkflowCandidateAnalysis,
    budget: &mut Budget,
    policy: WorkflowCompilePolicy,
    schema_budget: SchemaBudget,
) {
    let address = &query.consumer.address;
    let Some(context) = block_context(definition, &address.block, policy) else {
        analysis.diagnostic = Some("consumer Block does not exist".into());
        analysis.incomplete = true;
        return;
    };
    let Some(consumer) = consumer(context.block, &query.consumer) else {
        analysis.diagnostic =
            Some("consumer field does not exist or does not belong to this node kind".into());
        analysis.incomplete = true;
        return;
    };
    let input_known = validate_root_schema(&definition.block.input, "input").is_ok();
    // A break condition or an Iteration output reads the body after a round:
    // the variables around it and body exports proven at every completion.
    let inner = consumer.result_scope.then(|| {
        let mut path = address.block.clone();
        path.push(WorkflowBlockStep {
            node: address.node.clone(),
        });
        block_context(definition, &path, policy)
    });
    let BlockContext {
        mut declarations,
        owners,
        scopes,
        base,
        block,
    } = match inner {
        Some(Some(inner)) => inner,
        Some(None) => {
            analysis.diagnostic = Some("consumer body does not exist".into());
            analysis.incomplete = true;
            return;
        }
        None => context,
    };
    let scope = if consumer.result_scope {
        base.and_then(|base| {
            control_flow(block, policy)
                .ok()
                .map(|flow| flow.scopes.completion_scope(&declarations, &base))
        })
    } else {
        scopes.and_then(|mut scopes| scopes.remove(&address.node))
    };
    let scope = scope.as_ref();
    // Entry scopes use Null as a cheap presence proof for an unrefined
    // declaration. Concrete refinements, such as a fail-branch error object,
    // must drive resolution, compatibility and catalog enumeration together.
    if let Some(scope) = scope {
        for (id, schema) in &scope.0 {
            if !schema.is_null() && declarations.0.get(id) != Some(schema) {
                declarations.0.insert(id.clone(), schema.clone());
            }
        }
    }
    let mut inference = ChoiceInference {
        schemas: SchemaInference::new(&declarations, &address.node, schema_budget),
        arrays: BTreeMap::new(),
        destinations: BTreeMap::new(),
    };
    let mut consumer = position(consumer, &query.consumer.path, &mut inference.schemas);
    if let Some(consumer) = &mut consumer
        && matches!(
            query.consumer.field,
            WorkflowConsumerField::ConditionVariable { .. }
                | WorkflowConsumerField::BreakConditionVariable
        )
    {
        consumer.expected = None;
        consumer.necessary = NecessaryCondition::None;
    }
    if let Some(consumer) = &mut consumer
        && matches!(query.consumer.field, WorkflowConsumerField::ListFilterValue)
        && let Some(WorkflowNodeDefinition::List {
            input: WorkflowValue::Reference { path },
            filter: Some(filter),
            ..
        }) = block.nodes.get(&address.node)
        && let Ok(array) = inference.schemas.resolve(path)
        && let Some(mut item) = array.get("items")
    {
        for key in &filter.path {
            item = item
                .get("properties")
                .and_then(|fields| fields.get(key))
                .unwrap_or(&Value::Null);
        }
        if matches!(super::schema_type(item), Some("number" | "integer")) {
            consumer.expected = None;
            consumer.necessary = NecessaryCondition::NumberOrString;
        } else {
            consumer.expected =
                super::schema_type(item).map(|kind| Cow::Owned(serde_json::json!({"type":kind})));
        }
    }
    let invalid_consumer = consumer.is_none();
    let expected = consumer
        .as_ref()
        .and_then(|consumer| consumer.expected.as_deref());
    let destination = match consumer.as_ref().map(|consumer| consumer.necessary) {
        Some(NecessaryCondition::ForbiddenField) => DestinationContract::ForbiddenField,
        Some(NecessaryCondition::ToolArgumentsObject) => DestinationContract::ToolArgumentsObject,
        Some(NecessaryCondition::NumberOrString) => DestinationContract::NumberOrString,
        Some(NecessaryCondition::EqualityOperand) => DestinationContract::Equality(expected),
        // Position expectations are constructed natively or read from admitted
        // producer contracts. Derived List item unions are valid expectations
        // even though authored schemas use a narrower vocabulary.
        _ => expected.map_or(DestinationContract::Unknown, DestinationContract::Complete),
    };
    let contract = ConsumerContract {
        destination,
        arrays: consumer
            .as_ref()
            .map_or(&[], |consumer| consumer.arrays.as_slice()),
        selected: consumer
            .as_ref()
            .and_then(|consumer| match consumer.expression {
                Expression::Value(value) => Some(value),
                Expression::Predicate(_) => None,
            }),
    };
    if invalid_consumer {
        analysis.diagnostic = Some("consumer expression position does not name a value".into());
    } else if scope.is_none() {
        analysis.diagnostic = Some(
            "candidate control flow or scope contract is incomplete; no availability proof".into(),
        );
    }
    analysis.incomplete = invalid_consumer || scope.is_none() || !input_known;
    if let Some(reference) = &query.reference {
        let selected = choice(
            reference.clone(),
            scope,
            contract,
            &owners,
            invalid_consumer,
            &mut inference,
        );
        if budget.admit(&selected) {
            analysis.selected = Some(selected);
        }
    }
    let search = query.search.to_lowercase();
    let mut pending: Vec<_> = declarations
        .0
        .iter()
        .rev()
        .map(|(id, schema)| (vec![id.clone()], schema))
        .collect();
    let mut visits = 0;
    while let Some((path, schema)) = pending.pop() {
        visits += 1;
        if visits > MAX_ANALYSIS_VISITS {
            budget.truncated = true;
            break;
        }
        // Presentation titles widen discovery before the same bounded catalog
        // admission. They never name synthetic inputs/results or prove scope.
        let title_match = owners.get(&path[0]).is_some_and(|block| {
            title_matches.contains(&WorkflowNodeAddress {
                block: block.clone(),
                node: path[0].clone(),
            })
        });
        // As Dify, an object output lists its fields, never itself whole.
        let whole_object = path.len() == 1 && schema.get("properties").is_some();
        if !whole_object && (title_match || path.join(".").to_lowercase().contains(&search)) {
            if analysis.references.len() >= query.limit {
                budget.truncated = true;
                break;
            }
            let mut item = choice(
                path.clone(),
                scope,
                contract,
                &owners,
                invalid_consumer,
                &mut inference,
            );
            // Optional declared fields still expose their contracts, while the
            // shared resolver truthfully marks them unavailable for traversal.
            if item.schema.is_none() && !schema.is_null() {
                item.schema = inference.schemas.copy(schema).ok();
            }
            if budget.admit(&item) {
                analysis.references.push(item);
            }
        }
        if path.len() < super::MAX_REFERENCE_COMPONENTS
            && let Some(properties) = schema.get("properties").and_then(Value::as_object)
        {
            for (key, child) in properties.iter().rev() {
                if pending.len() + visits >= MAX_ANALYSIS_VISITS {
                    budget.truncated = true;
                    break;
                }
                if key.is_empty() || key.len() > 64 {
                    continue;
                }
                let mut child_path = path.clone();
                child_path.push(key.clone());
                pending.push((child_path, child));
            }
        }
    }
    if inference.schemas.budget.exhausted {
        budget.truncated = true;
        analysis.diagnostic.get_or_insert_with(|| {
            "analysis schema inference budget exhausted; unfinished proofs remain unknown".into()
        });
    }
}
