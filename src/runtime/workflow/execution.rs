//! The shared root and body executor. Native children settle inline.
mod locals;
use super::expressions::{bounded_value_bytes, construction_bytes, reference_value};
use super::read_model::{WorkflowInstanceView, WorkflowState};
use super::{
    BTreeMap, MAX_VALUE_BYTES, RuntimeEvent, Value, WorkflowBlockInstance, WorkflowBlockProgram,
    WorkflowDefinitionPath, WorkflowExecutionOutcome, WorkflowNodeInstance, WorkflowNodeProgram,
    WorkflowPort, WorkflowRun, WorkflowRunError, WorkflowRunPolicy, WorkflowRuntime,
    evaluate_value,
};
pub(super) use locals::Variables;
#[cfg(test)]
pub(super) use locals::test_variables;
use locals::{Liveness, Local, LocalReservation, capacity};
use std::sync::Arc;

#[cfg(test)]
pub(super) struct NodeFrontierHook {
    pub node: String,
    pub entered: tokio::sync::oneshot::Sender<()>,
    pub release: tokio::sync::oneshot::Receiver<()>,
}

#[cfg(test)]
pub(super) struct IterationFrontierHook {
    pub iteration: u32,
    pub entered: tokio::sync::oneshot::Sender<()>,
    pub release: tokio::sync::oneshot::Receiver<()>,
}

/// An Iteration's value, as Dify's `output`: the rounds' values in order. A
/// round left out by `continue_on_error` is `null`, so its items are open;
/// flattening joins rounds that produced arrays.
pub(super) fn iteration_result_schema(
    produced: Option<&Value>,
    mode: super::WorkflowIterationErrorMode,
    flatten: bool,
) -> Value {
    let item = produced.and_then(|produced| {
        if flatten && super::schema_type(produced) == Some("array") {
            produced.get("items").cloned()
        } else {
            Some(produced.clone())
        }
    });
    let array = match item {
        Some(item) if mode != super::WorkflowIterationErrorMode::ContinueOnError => {
            serde_json::json!({"type": "array", "items": item})
        }
        _ => serde_json::json!({"type": "array"}),
    };
    serde_json::json!({"type": "object", "properties": {"output": array}, "required": ["output"], "additionalProperties": false})
}

/// Conservative *admissible* maxima, not an up-front bill. A branch may be
/// inactive and even a `u32::MAX` Loop may break immediately. Saturating an
/// expansion above the finite run policy cannot change the admitted maximum.
pub(super) fn static_execution_bound(
    block: &WorkflowBlockProgram,
    policy: WorkflowRunPolicy,
) -> (usize, usize, usize) {
    let mut steps = block.nodes.len();
    let mut agents = 0usize;
    let mut calls = 0usize;
    for node in block.nodes.values() {
        match node {
            WorkflowNodeProgram::Agent(_) => agents = agents.saturating_add(1),
            WorkflowNodeProgram::Model(model) => {
                calls = calls
                    .saturating_add(1 + model.retry.map_or(0, |retry| retry.max_retries as usize));
            }
            WorkflowNodeProgram::Loop {
                body, loop_count, ..
            } => {
                let (nested_steps, nested_agents, nested_calls) =
                    static_execution_bound(body, policy);
                let rounds = *loop_count as usize;
                // Each round has its own admission before the body starts.
                steps = steps.saturating_add(nested_steps.saturating_add(1).saturating_mul(rounds));
                agents = agents.saturating_add(nested_agents.saturating_mul(rounds));
                calls = calls.saturating_add(nested_calls.saturating_mul(rounds));
            }
            WorkflowNodeProgram::Iteration { body, .. } => {
                // Array length is dynamic. Only dimensions used by this body
                // become runtime-bounded, independent of sibling traversal order.
                let (_, nested_agents, nested_calls) = static_execution_bound(body, policy);
                steps = policy.steps as usize;
                if nested_agents != 0 {
                    agents = policy.agent_runs as usize;
                }
                if nested_calls != 0 {
                    calls = policy.model_calls as usize;
                }
            }
            _ => {}
        }
    }
    (
        steps.min(policy.steps as usize),
        agents.min(policy.agent_runs as usize),
        calls.min(policy.model_calls as usize),
    )
}

#[derive(Debug, Default)]
pub(super) struct RunBudgets {
    policy: WorkflowRunPolicy,
    steps: usize,
    agents: usize,
    model_calls: usize,
    retained_bytes: usize,
    reserved_bytes: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StepCharge {
    StepOnly,
    Agent,
    Model,
}

impl RunBudgets {
    pub(super) fn for_program(program: &super::WorkflowProgram) -> Self {
        Self {
            policy: program.policy().run,
            ..Self::reserved(program.retained_bound)
        }
    }

    pub(super) fn reserved(bytes: usize) -> Self {
        Self {
            reserved_bytes: bytes,
            ..Self::default()
        }
    }

    /// A preflight check never reserves a call across a retry delay.
    fn check_model_retry(
        &self,
        cancellation: &crate::runtime::cancellation::ExecutionCancellation,
    ) -> Result<(), WorkflowRunError> {
        if cancellation.is_cancelled() {
            return Err(WorkflowRunError::from_cancellation(cancellation));
        }
        if self.model_calls >= self.policy.model_calls as usize {
            return Err(WorkflowRunError::LimitExceeded(
                super::WorkflowLimit::ModelCalls,
            ));
        }
        Ok(())
    }

    /// Charge a new logical call without admitting the same node twice.
    fn admit_model_retry(
        &mut self,
        cancellation: &crate::runtime::cancellation::ExecutionCancellation,
    ) -> Result<(), WorkflowRunError> {
        self.check_model_retry(cancellation)?;
        self.model_calls += 1;
        Ok(())
    }

    fn admit(
        &mut self,
        charge: StepCharge,
        cancellation: &crate::runtime::cancellation::ExecutionCancellation,
    ) -> Result<(), WorkflowRunError> {
        if cancellation.is_cancelled() {
            return Err(WorkflowRunError::from_cancellation(cancellation));
        }
        if self.steps >= self.policy.steps as usize {
            return Err(WorkflowRunError::LimitExceeded(super::WorkflowLimit::Steps));
        }
        if charge == StepCharge::Model && self.model_calls >= self.policy.model_calls as usize {
            return Err(WorkflowRunError::LimitExceeded(
                super::WorkflowLimit::ModelCalls,
            ));
        }
        if charge == StepCharge::Agent && self.agents >= self.policy.agent_runs as usize {
            return Err(WorkflowRunError::LimitExceeded(
                super::WorkflowLimit::Agents,
            ));
        }
        if cancellation.is_cancelled() {
            return Err(WorkflowRunError::from_cancellation(cancellation));
        }
        self.steps += 1;
        self.agents += usize::from(charge == StepCharge::Agent);
        self.model_calls += usize::from(charge == StepCharge::Model);
        Ok(())
    }
}

/// Only reserve peers that can construct their results together. Dynamic
/// containers run their own frontier against the same run budget.
fn result_bound(node: &WorkflowNodeProgram) -> usize {
    match node {
        WorkflowNodeProgram::Start
        | WorkflowNodeProgram::Branch { .. }
        | WorkflowNodeProgram::LoopEnd
        | WorkflowNodeProgram::Assigner { .. }
        | WorkflowNodeProgram::Iteration { .. } => 0,
        WorkflowNodeProgram::ReadContent { limit, .. } => super::content::page_bound(*limit),
        WorkflowNodeProgram::Review { actions, .. } => {
            schema_value_bound(&super::review::result_schema(actions))
        }
        WorkflowNodeProgram::Agent(agent) if agent.on_error.is_stop() => {
            schema_value_bound(&agent.value_schema())
        }
        WorkflowNodeProgram::Tool {
            result, on_error, ..
        } if on_error.is_stop() => schema_value_bound(&result.schema()),
        WorkflowNodeProgram::Loop { output_schema, .. }
        | WorkflowNodeProgram::Aggregate { output_schema, .. } => schema_value_bound(output_schema),
        _ => MAX_VALUE_BYTES,
    }
}

/// Charge copies that coexist with a result. A Model transfers its final
/// prompt to the provider before constructing the output, so only a saved
/// retry prompt needs additional space beside its result reservation.
fn scratch_bytes(
    node: &WorkflowNodeProgram,
    values: &Variables,
) -> Result<usize, WorkflowRunError> {
    let input = values
        .get("args")
        .map_or(&Value::Null, |local| &local.value);
    let size = |value: &super::WorkflowValue| construction_bytes(value, input, values);
    let rendered = |parts: &[super::WorkflowValue]| {
        parts.iter().try_fold(0_usize, |total, part| {
            Ok::<_, WorkflowRunError>((total + size(part)?).min(MAX_VALUE_BYTES))
        })
    };
    match node {
        WorkflowNodeProgram::Tool {
            arguments: super::tool::WorkflowToolArguments::Value(value),
            ..
        } => size(value),
        WorkflowNodeProgram::Tool { .. } => Ok(MAX_VALUE_BYTES),
        WorkflowNodeProgram::ReadContent { source, limit, .. } => {
            Ok(size(source)? + *limit as usize)
        }
        WorkflowNodeProgram::Template { variables, .. } => {
            let mut bytes = 2;
            for (index, (key, value)) in variables.iter().enumerate() {
                bytes += super::defaults::serialized_bytes(key)?
                    + 1
                    + usize::from(index != 0)
                    + size(value)?;
                if bytes >= MAX_VALUE_BYTES {
                    return Ok(MAX_VALUE_BYTES);
                }
            }
            Ok(bytes)
        }
        WorkflowNodeProgram::Review { content, .. } => rendered(content),
        WorkflowNodeProgram::Agent(agent) => rendered(&agent.task),
        WorkflowNodeProgram::Model(model) if model.retry.is_some() => {
            model.messages.iter().try_fold(0_usize, |total, message| {
                Ok((total + rendered(&message.content)?).min(MAX_VALUE_BYTES))
            })
        }
        WorkflowNodeProgram::List {
            filter, extract, ..
        } => {
            let filter = filter.as_ref().filter(|filter| {
                !matches!(
                    filter.operator,
                    super::WorkflowListOperator::Empty | super::WorkflowListOperator::NotEmpty
                )
            });
            let filter_bytes = filter
                .map(|filter| size(&filter.value))
                .transpose()?
                .unwrap_or_default();
            Ok(filter_bytes.max(extract.as_ref().map(size).transpose()?.unwrap_or_default()))
        }
        _ => Ok(0),
    }
}

fn reserve_node(
    run: &WorkflowRun,
    node: &WorkflowNodeProgram,
    values: &Variables,
) -> Result<LocalReservation, WorkflowRunError> {
    let input = values
        .get("args")
        .map_or(&Value::Null, |local| &local.value);
    let bytes = match node {
        WorkflowNodeProgram::Return { output } => construction_bytes(output, input, values)?,
        _ => result_bound(node),
    };
    let mut reservation = LocalReservation::reserve(run, bytes)?;
    reservation.retain_bytes(scratch_bytes(node, values)?)?;
    Ok(reservation)
}

fn schema_value_bound(schema: &Value) -> usize {
    if let Some(values) = super::finite_schema_values(schema) {
        // JSON Schema considers integral float and integer encodings equal.
        // Their serialized sizes can differ, including inside containers.
        let mut pending = values.iter().collect::<Vec<_>>();
        while let Some(value) = pending.pop() {
            match value {
                Value::Number(_) => return MAX_VALUE_BYTES,
                Value::Array(items) => pending.extend(items),
                Value::Object(fields) => pending.extend(fields.values()),
                _ => (),
            }
        }
        return values
            .iter()
            .map(|value| serde_json::to_vec(value).expect("schema JSON").len())
            .max()
            .unwrap_or(MAX_VALUE_BYTES)
            .min(MAX_VALUE_BYTES);
    }
    match super::schema_type(schema) {
        Some("null") => 4,
        Some("boolean") => 5,
        Some("object") if schema.get("additionalProperties") == Some(&Value::Bool(false)) => {
            let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
                return 2;
            };
            let bytes = properties.iter().fold(2_usize, |bytes, (key, value)| {
                bytes.saturating_add(
                    serde_json::to_vec(key).expect("schema key").len()
                        + 2
                        + schema_value_bound(value),
                )
            });
            bytes
                .saturating_sub(usize::from(!properties.is_empty()))
                .min(MAX_VALUE_BYTES)
        }
        _ => MAX_VALUE_BYTES,
    }
}

/// Prepare every changed owner before publishing any write. The old versions
/// stay charged for as long as any admitted reader still holds its snapshot.
fn merge_writes(
    run: &WorkflowRun,
    values: &mut Variables,
    writes: Vec<(String, String, Value)>,
) -> Result<(), WorkflowRunError> {
    let mut updates = BTreeMap::<String, BTreeMap<String, Value>>::new();
    for (owner, label, value) in writes {
        updates.entry(owner).or_default().insert(label, value);
    }
    let mut prepared = Vec::new();
    for (owner, fields) in updates {
        let current = values
            .get(&owner)
            .ok_or_else(|| WorkflowRunError::InvalidProgram("assigned owner is missing".into()))?;
        let Value::Object(variables) = &current.value else {
            return Err(WorkflowRunError::InvalidProgram(
                "assigned owner is not an object".into(),
            ));
        };
        let previous_bytes = current.reservation.bytes;
        let mut bytes = previous_bytes;
        for (label, value) in &fields {
            let previous = variables.get(label).ok_or_else(|| {
                WorkflowRunError::InvalidProgram("assigned variable is missing".into())
            })?;
            bytes = bytes - bounded_value_bytes(previous)? + bounded_value_bytes(value)?;
        }
        let mut reservation = LocalReservation::reserve(run, previous_bytes.max(bytes))?;
        let mut merged = variables.clone();
        merged.extend(fields);
        let value = Value::Object(merged);
        reservation.commit(&value)?;
        prepared.push((owner, Arc::new(Local { value, reservation })));
    }
    for (owner, value) in prepared {
        values.insert(owner, value);
    }
    Ok(())
}

pub(super) struct BlockOutput {
    pub(super) value: Value,
    _reservation: LocalReservation,
}

struct GraphOutcome {
    values: Variables,
    returned: BTreeMap<String, Local>,
    ended: bool,
}

impl WorkflowRuntime {
    /// The root block: the workflow's input in, its Return's output out.
    pub(super) async fn execute_block<'a>(
        &'a self,
        run: &'a WorkflowRun,
        block: &'a WorkflowBlockProgram,
        context: &'a super::WorkflowExecutionContext,
        mut input: Value,
        invocations: Vec<u32>,
        cancellation: &'a crate::runtime::cancellation::ExecutionCancellation,
    ) -> Result<BlockOutput, WorkflowRunError> {
        let original = LocalReservation::reserve(run, bounded_value_bytes(&input)?)?;
        let mut reservation = LocalReservation::reserve(run, MAX_VALUE_BYTES)?;
        super::apply_schema_defaults(&block.input_schema, &mut input)?;
        drop(original);
        validate_commit(&block.input_schema, &input)?;
        context
            .authorize_content(&block.input_schema, &input, cancellation)
            .await?;
        reservation.commit(&input)?;
        let mut values = Variables::new();
        values.insert(
            "args".into(),
            Arc::new(Local {
                value: input,
                reservation,
            }),
        );
        let graph = self
            .execute_graph(
                run,
                block,
                context,
                values,
                invocations,
                run.program.policy().run.parallel as usize,
                cancellation,
            )
            .await?;
        if graph.returned.is_empty() {
            return Err(WorkflowRunError::InvalidProgram(
                "no active Return node".into(),
            ));
        }
        // Move fields and transfer their leases. No second copy of each Return
        // or of the merged object has to fit beside the originals.
        let mut result = serde_json::Map::new();
        let mut exported = LocalReservation::new(run);
        for local in graph.returned.into_values() {
            let Value::Object(object) = local.value else {
                return Err(WorkflowRunError::InvalidValue(
                    "Return output must be an object".into(),
                ));
            };
            exported.absorb(local.reservation);
            for (key, value) in object {
                if result.get(&key).is_some_and(|previous| previous != &value) {
                    return Err(WorkflowRunError::InvalidValue(format!(
                        "active Return nodes conflict on output {key:?}"
                    )));
                }
                result.insert(key, value);
            }
        }
        let value = Value::Object(result);
        exported.commit(&value)?;
        validate_commit(&block.output_schema, &value)?;
        context
            .authorize_content(&block.output_schema, &value, cancellation)
            .await?;
        Ok(BlockOutput {
            value,
            _reservation: exported,
        })
    }

    /// Every block instance, root or body round, enters and exits here.
    /// Boxed only because bodies recursively invoke the same executor. A body
    /// exports only the variables consumed by its enclosing exit expression.
    #[allow(clippy::too_many_arguments)]
    fn execute_graph<'a>(
        &'a self,
        run: &'a WorkflowRun,
        block: &'a WorkflowBlockProgram,
        context: &'a super::WorkflowExecutionContext,
        values: Variables,
        invocations: Vec<u32>,
        width: usize,
        cancellation: &'a crate::runtime::cancellation::ExecutionCancellation,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<GraphOutcome, WorkflowRunError>> + Send + 'a>,
    > {
        Box::pin(async move {
            let instance = WorkflowBlockInstance {
                run: run.run_id.clone(),
                definition: WorkflowDefinitionPath {
                    workflow_id: run.program.id.clone(),
                    blocks: block.path.clone(),
                },
                invocations,
            };
            self.read_model.block(&run.run_id, &instance);
            self.emit_observability(
                run,
                RuntimeEvent::WorkflowBlockStarted {
                    instance: instance.clone(),
                },
            );
            let result = Box::pin(self.execute_block_body(
                run,
                block,
                &instance,
                context,
                values,
                width,
                cancellation,
            ))
            .await;
            self.read_model.update(&run.run_id, |view| {
                if let Some(view) = view
                    .instances
                    .iter_mut()
                    .find(|view| view.block == instance && view.node.is_none())
                {
                    view.state = WorkflowState::Settled {
                        outcome: outcome(&result),
                    };
                }
            });
            self.emit_observability(
                run,
                RuntimeEvent::WorkflowBlockSettled {
                    instance,
                    outcome: outcome(&result),
                },
            );
            result
        })
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    async fn execute_block_body<'a>(
        &'a self,
        run: &'a WorkflowRun,
        block: &'a WorkflowBlockProgram,
        instance: &WorkflowBlockInstance,
        context: &'a super::WorkflowExecutionContext,
        mut values: Variables,
        width: usize,
        cancellation: &'a crate::runtime::cancellation::ExecutionCancellation,
    ) -> Result<GraphOutcome, WorkflowRunError> {
        use futures_util::{StreamExt, stream::FuturesUnordered};
        let mut live = Liveness::new(block, &mut values);
        let mut waiting = block
            .nodes
            .keys()
            .map(|id| (id.clone(), 0usize))
            .collect::<BTreeMap<_, _>>();
        for edge in block.outgoing.values().flatten() {
            *waiting.get_mut(&edge.to).expect("compiled target") += 1;
        }
        let mut active = std::collections::BTreeSet::from([block.entry.clone()]);
        let mut ready = std::collections::BTreeSet::from([block.entry.clone()]);
        // A handled failure keeps its diagnostic value for the fail branch,
        // but does not publish the producer's successful output contract.
        let mut failed_outputs = imbl::OrdSet::new();
        let admitting = std::sync::atomic::AtomicBool::new(true);
        let mut pending = FuturesUnordered::new();
        let mut failures = BTreeMap::new();
        let mut returned = BTreeMap::new();
        let mut ended = false;
        loop {
            // Choose a stable wave before polling any of its futures. Refill
            // only after the wave drains, so a fast sibling cannot win memory
            // needed by an earlier ordinal. A smaller ready consumer may make
            // progress and release a producer that a blocked node needs.
            if pending.is_empty() && failures.is_empty() && !ready.is_empty() {
                context.check_workflow_deadline(cancellation);
                if cancellation.is_cancelled() {
                    return Err(WorkflowRunError::from_cancellation(cancellation));
                }
                let mut blocked = None;
                let mut candidates = std::mem::take(&mut ready).into_iter();
                while let Some(id) = candidates.next() {
                    let node = &block.nodes[&id];
                    // A dynamic node acquires more leases during execution.
                    // Keep its ordinal between waves so neither a sibling's
                    // release nor a racing write can decide if it fits.
                    let dynamic = dynamic_reservations(node);
                    if pending.len() >= width || (dynamic && !pending.is_empty()) {
                        ready.insert(id);
                        ready.extend(candidates);
                        break;
                    }
                    let scope = live.scope(&id, &values);
                    let reservation = match reserve_node(run, node, &scope) {
                        Ok(reservation) => reservation,
                        Err(error) => {
                            blocked.get_or_insert(error);
                            ready.insert(id);
                            continue;
                        }
                    };
                    let failed_outputs = failed_outputs.clone();
                    let admitting = &admitting;
                    pending.push(async move {
                        #[cfg(test)]
                        self.node_frontier(&id).await;
                        if !admitting.load(std::sync::atomic::Ordering::Acquire) {
                            return (id, None);
                        }
                        let result = self
                            .execute_node(
                                run,
                                block,
                                instance,
                                context,
                                scope,
                                &failed_outputs,
                                &id,
                                width,
                                cancellation,
                                reservation,
                            )
                            .await;
                        (id, Some(result))
                    });
                    if dynamic {
                        ready.extend(candidates);
                        break;
                    }
                }
                if pending.is_empty() {
                    return Err(blocked.unwrap_or_else(capacity));
                }
            }
            let Some((id, settled)) = pending.next().await else {
                break;
            };
            let Some(settled) = settled else { continue };
            match settled {
                Err(error) => {
                    admitting.store(false, std::sync::atomic::Ordering::Release);
                    failures.insert(id, error);
                }
                Ok(output) => {
                    let NodeCompletion {
                        value,
                        returned: result,
                        port,
                        ended: exit,
                        writes,
                        reservation: completed,
                    } = output;
                    let assigner = matches!(block.nodes[&id], WorkflowNodeProgram::Assigner { .. });
                    let merged = merge_writes(run, &mut values, writes);
                    if merged.is_err() {
                        admitting.store(false, std::sync::atomic::Ordering::Release);
                    }
                    if assigner {
                        self.emit_observability(
                            run,
                            RuntimeEvent::WorkflowNodeOutputRecorded {
                                instance: WorkflowNodeInstance {
                                    block: instance.clone(),
                                    node: id.clone(),
                                    visit: 0,
                                },
                                value: match &merged {
                                    Ok(()) => node_trace_json(&TraceVariables(&values)),
                                    Err(error) => node_trace_json(&error.to_string()),
                                },
                            },
                        );
                        self.settle_node(
                            run,
                            WorkflowNodeInstance {
                                block: instance.clone(),
                                node: id.clone(),
                                visit: 0,
                            },
                            outcome(&merged),
                        );
                    }
                    if let Err(error) = merged {
                        failures.insert(id, error);
                        continue;
                    }
                    if let Some(value) = value {
                        values.insert(id.clone(), value);
                    }
                    if port == WorkflowPort::Fail {
                        failed_outputs.insert(id.clone());
                    }
                    if let Some(value) = result {
                        returned.insert(id.clone(), value);
                    }
                    drop(completed);
                    ended |= exit;
                    // Resolve every edge, including inactive outcomes. A join is
                    // admitted once all incoming paths are settled, and runs once
                    // if at least one incoming path was selected.
                    let mut resolved = std::collections::VecDeque::from([(id, Some(port))]);
                    while let Some((from, port)) = resolved.pop_front() {
                        live.resolve(&from, &mut values);
                        for edge in &block.outgoing[&from] {
                            if port.as_ref() == Some(&edge.port) {
                                active.insert(edge.to.clone());
                            }
                            let remaining = waiting.get_mut(&edge.to).expect("compiled target");
                            *remaining -= 1;
                            if *remaining == 0 {
                                if active.contains(&edge.to) {
                                    ready.insert(edge.to.clone());
                                } else {
                                    resolved.push_back((edge.to.clone(), None));
                                }
                            }
                        }
                    }
                }
            }
        }
        // FuturesUnordered is drained before propagating failure/cancellation;
        // every admitted native child keeps its physical settlement owner.
        if let Some(error) = merged_failures(failures) {
            return Err(error);
        }
        if cancellation.is_cancelled() {
            return Err(WorkflowRunError::from_cancellation(cancellation));
        }
        Ok(GraphOutcome {
            values,
            returned,
            ended,
        })
    }

    /// Pause before admission, including before the graph's failure gate.
    #[cfg(test)]
    async fn node_frontier(&self, node: &str) {
        let hook = {
            let mut slot = self.node_frontier.lock().expect("node frontier");
            if slot.as_ref().is_some_and(|hook| hook.node == node) {
                slot.take()
            } else {
                None
            }
        };
        if let Some(hook) = hook {
            let _ = hook.entered.send(());
            let _ = hook.release.await;
        }
    }

    /// Test-only pause before round `round` is admitted.
    #[cfg(test)]
    async fn round_frontier(&self, round: u32) {
        let hook = {
            let mut slot = self.iteration_frontier.lock().expect("iteration frontier");
            if slot.as_ref().is_some_and(|hook| hook.iteration == round) {
                slot.take()
            } else {
                None
            }
        };
        if let Some(hook) = hook {
            let _ = hook.entered.send(());
            let _ = hook.release.await;
        }
    }

    /// Admit one Loop or Iteration round: one step, under the same lock
    /// that orders every other admission, then its block instance.
    fn admit_round(
        &self,
        run: &WorkflowRun,
        instance: &WorkflowBlockInstance,
        node: &WorkflowNodeInstance,
        body: &WorkflowBlockProgram,
        round: u32,
        cancellation: &crate::runtime::cancellation::ExecutionCancellation,
    ) -> Result<(WorkflowBlockInstance, Vec<u32>), WorkflowRunError> {
        {
            let mut budgets = run.budgets.lock().expect("run budgets");
            budgets.admit(StepCharge::StepOnly, cancellation)?;
            self.read_model.update(&run.run_id, |view| {
                view.steps_consumed = budgets.steps;
                view.agents_consumed = budgets.agents;
                view.model_calls_consumed = budgets.model_calls;
                if let Some(row) = view
                    .instances
                    .iter_mut()
                    .find(|row| row.block == node.block && row.node.as_ref() == Some(&node.node))
                {
                    row.iteration = Some(round);
                }
            });
        }
        let mut invocations = instance.invocations.clone();
        invocations.push(round);
        let body_instance = WorkflowBlockInstance {
            run: run.run_id.clone(),
            definition: WorkflowDefinitionPath {
                workflow_id: run.program.id.clone(),
                blocks: body.path.clone(),
            },
            invocations: invocations.clone(),
        };
        self.emit_observability(
            run,
            RuntimeEvent::WorkflowLoopIterationAdmitted {
                node: node.clone(),
                body: body_instance.clone(),
                iteration: round,
            },
        );
        Ok((body_instance, invocations))
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    async fn execute_node<'a>(
        &'a self,
        run: &'a WorkflowRun,
        block: &'a WorkflowBlockProgram,
        instance: &WorkflowBlockInstance,
        context: &'a super::WorkflowExecutionContext,
        mut values: Variables,
        failed_outputs: &imbl::OrdSet<String>,
        node_id: &str,
        width: usize,
        cancellation: &'a crate::runtime::cancellation::ExecutionCancellation,
        mut reservation: LocalReservation,
    ) -> Result<NodeCompletion, WorkflowRunError> {
        let args = values.get("args").cloned();
        let input = args.as_ref().map_or(&Value::Null, |local| &local.value);
        let mut selected = WorkflowPort::Next;
        let mut ended = false;
        let mut writes = Vec::new();
        context.check_workflow_deadline(cancellation);
        let node = &block.nodes[node_id];
        let node_instance = WorkflowNodeInstance {
            block: instance.clone(),
            node: node_id.to_owned(),
            visit: 0,
        };
        let mut started = false;
        let mut effect_started = false;
        let result = Box::pin(async {
            // Node admission frontier: cancellation observation and aggregate
            // count reservation are synchronous, before any child preparation.
            {
                let mut budgets = run.budgets.lock().expect("run budgets");
                let charge = match node {
                    WorkflowNodeProgram::Agent(_) => StepCharge::Agent,
                    WorkflowNodeProgram::Model(_) => StepCharge::Model,
                    _ => StepCharge::StepOnly,
                };
                budgets.admit(charge, cancellation)?;
                // Both locks belong to Workflow; no callback or await enters
                // another owner. Admission and its bounded native cut commit
                // together before the first poll of any descendant work.
                self.read_model.update(&run.run_id, |view| {
                    view.steps_consumed = budgets.steps;
                    view.agents_consumed = budgets.agents;
                    view.model_calls_consumed = budgets.model_calls;
                    // Append only after admission, under the same lock that
                    // orders parallel starts. Later state updates keep this
                    // position, including across nested blocks and loops.
                    view.instances.push(WorkflowInstanceView::started(&node_instance, node));
                });
            }
            self.emit_observability(
                run,
                RuntimeEvent::WorkflowNodeStarted {
                    instance: node_instance.clone(),
                },
            );
            started = true;
            self.record_node_input(run, &node_instance, node, input, &values);
            // This lease owns the complete admission/settlement future,
            // including approval or staged Agent cleanup. It retires only
            // after the native owner returned; it is not outcome authority.
            let _native_owner = if matches!(
                node,
                WorkflowNodeProgram::Agent(_)
                    | WorkflowNodeProgram::Model(_)
                    | WorkflowNodeProgram::Review { .. }
            ) {
                Some(context.native.descendants.enter())
            } else {
                None
            };
            // Construct and validate effect inputs before opening a durable
            // scheduled receipt. Retry attempts share the same funded owner.
            let mut begin_effect = || -> Result<(), WorkflowRunError> {
                if let Some(effects) = &run.effects && let Some(kind) = super::scheduled::effects::ScheduledEffects::kind(node) {
                    effects.begin(&node_instance, kind)?;
                    effect_started = true;
                }
                Ok(())
            };
            match node {
                WorkflowNodeProgram::Start => Ok(None),
                WorkflowNodeProgram::Loop { loop_variables, break_condition, loop_count, body, output_schema } => {
                    let current = super::expressions::evaluate_object(
                        loop_variables.iter().map(|variable| (variable.label.as_str(), &variable.value)), input, &values,
                    )?;
                    validate_commit(output_schema, &current)?;
                    reservation.commit(&current)?;
                    values.insert(node_id.to_owned(), Arc::new(Local { value: current, reservation: reservation.take() }));
                    // As Dify, a condition on what no round has set yet does
                    // not break before the first round.
                    let breaks = |values: &Variables| break_condition.as_ref().map_or(Ok(false), |condition| super::expressions::evaluate_condition(condition, input, values, |bytes| LocalReservation::reserve(run, bytes)));
                    let mut status = match breaks(&values) {
                        Ok(true) => Some(super::WorkflowLoopExit::LoopBreak),
                        Ok(false) => None,
                        Err(WorkflowRunError::UncommittedReference(path))
                            if path.first().is_some_and(|producer| body.nodes.contains_key(producer) && !values.contains_key(producer)) => None,
                        Err(error) => return Err(error),
                    };
                    let mut round = 0u32;
                    while status.is_none() {
                        round = round.checked_add(1).ok_or(WorkflowRunError::LimitExceeded(super::WorkflowLimit::Steps))?;
                        #[cfg(test)]
                        self.round_frontier(round).await;
                        context.check_workflow_deadline(cancellation);
                        let (body_instance, invocations) = self.admit_round(run, instance, &node_instance, body, round, cancellation)?;
                        let scope = values.clone();
                        values.remove(node_id);
                        let settled = self.execute_graph(run, body, context, scope, invocations, width, cancellation).await;
                        self.emit_observability(run, RuntimeEvent::WorkflowLoopIterationSettled {
                            node: node_instance.clone(), body: body_instance, iteration: round, outcome: outcome(&settled),
                        });
                        let graph = settled?;
                        let current = graph.values.get(node_id).cloned().ok_or_else(|| WorkflowRunError::InvalidProgram("Loop variables left the round".into()))?;
                        validate_commit(output_schema, &current.value)?;
                        if graph.ended || breaks(&graph.values)? {
                            status = Some(super::WorkflowLoopExit::LoopBreak);
                        } else if round == *loop_count {
                            status = Some(super::WorkflowLoopExit::LoopCompleted);
                        }
                        // The round's own locals retire here; its variables carry on.
                        drop(graph);
                        values.insert(node_id.to_owned(), current);
                    }
                    let status = status.expect("a Loop ends with a reason");
                    if cancellation.is_cancelled() { return Err(WorkflowRunError::from_cancellation(cancellation)); }
                    self.emit_observability(run, RuntimeEvent::WorkflowLoopExited { node: node_instance.clone(), iterations: round, status });
                    self.read_model.node(&node_instance, |view| view.loop_exit = Some(status));
                    Ok(None)
                }
                WorkflowNodeProgram::Iteration { iterator, output, parallel, error_handle_mode, flatten_output, body, output_schema } => {
                    use futures_util::{StreamExt, stream::FuturesUnordered};
                    let (super::WorkflowValue::Reference { path: iterator_path }, super::WorkflowValue::Reference { path: output_path }) = (iterator, output) else {
                        return Err(WorkflowRunError::InvalidProgram("Iteration requires reference selectors".into()));
                    };
                    let Value::Array(items) = reference_value(iterator_path, input, &values)? else {
                        return Err(WorkflowRunError::InvalidValue("Iteration input must be an array".into()));
                    };
                    let mut produced = BTreeMap::new();
                    let mut size = IterationSize::default();
                    let mut failures = BTreeMap::new();
                    let mut next = 0;
                    reservation.retain_bytes(br#"{"output":[]}"#.len())?;
                    while next < items.len() && failures.is_empty() {
                        let mut rounds = FuturesUnordered::new();
                        let mut outstanding = 0usize;
                        let mut planned = size;
                        // Containers run alone in a graph wave. Divide its width
                        // among sibling rounds so nested graphs cannot multiply
                        // concurrency or hold permits while awaiting children.
                        let fanout = width.min(*parallel as usize).min(items.len() - next);
                        let body_width = width / fanout;
                        while rounds.len() < fanout && next < items.len() {
                            let index = next;
                            let round = u32::try_from(index + 1).map_err(|_| WorkflowRunError::LimitExceeded(super::WorkflowLimit::Steps))?;
                            #[cfg(test)]
                            self.round_frontier(round).await;
                            // Never return past an admitted sibling. A full wave
                            // drains before retrying this same ordinal.
                            let prepare = (|| {
                                #[derive(serde::Serialize)]
                                struct Item<'a> { item: &'a Value, index: usize }
                                let bytes = super::defaults::serialized_bytes(&Item { item: &items[index], index })?;
                                let item = LocalReservation::reserve(run, bytes)?;
                                let mut scope = values.clone();
                                scope.insert(node_id.to_owned(), Arc::new(Local { value: serde_json::json!({"item":items[index], "index":index}), reservation: item }));
                                // A selector of an item or an outer value is known
                                // before the body runs. Fund that export and check
                                // its encoded aggregate before admitting effects.
                                let mut copy_bytes = 0;
                                if !body.nodes.contains_key(&output_path[0]) {
                                    let selected = reference_value(output_path, input, &scope)?;
                                    let bytes = bounded_value_bytes(selected)?;
                                    planned.add(selected, bytes);
                                    if planned.bytes(*flatten_output) > MAX_VALUE_BYTES { return Err(capacity()); }
                                    if output_path[0] != node_id { copy_bytes = bytes; }
                                }
                                let copy = LocalReservation::reserve(run, copy_bytes)?;
                                let peak = round_working_set(body, &scope);
                                let budgets = run.budgets.lock().expect("run budgets");
                                if !rounds.is_empty() && outstanding.saturating_add(peak) > budgets.reserved_bytes - budgets.retained_bytes {
                                    return Err(capacity());
                                }
                                Ok((scope, copy, peak))
                            })();
                            let (scope, copy, peak) = match prepare {
                                Ok(prepared) => prepared,
                                Err(_) if !rounds.is_empty() => break,
                                Err(error) => { failures.insert(round_key(index), error); break; }
                            };
                            context.check_workflow_deadline(cancellation);
                            let (body_instance, invocations) = match self.admit_round(run, instance, &node_instance, body, round, cancellation) {
                                Ok(admitted) => admitted,
                                Err(error) => { failures.insert(round_key(index), error); break; }
                            };
                            outstanding = outstanding.saturating_add(peak);
                            next += 1;
                            rounds.push(async move {
                                let settled = self.execute_graph(run, body, context, scope, invocations, body_width, cancellation).await;
                                let result = settled.and_then(|graph| export_round(graph, output_path, copy));
                                (index, body_instance, result)
                            });
                        }
                        while let Some((index, body_instance, result)) = rounds.next().await {
                            self.emit_observability(run, RuntimeEvent::WorkflowLoopIterationSettled {
                                node: node_instance.clone(), body: body_instance, iteration: u32::try_from(index + 1).unwrap_or(u32::MAX), outcome: outcome(&result),
                            });
                            let local = match result {
                                Ok(local) => local,
                                Err(error) if round_failed(&error) && !cancellation.is_cancelled() => match error_handle_mode {
                                    super::WorkflowIterationErrorMode::Terminated => { failures.insert(round_key(index), error); continue; }
                                    super::WorkflowIterationErrorMode::ContinueOnError => Local { value: Value::Null, reservation: LocalReservation::new(run) },
                                    super::WorkflowIterationErrorMode::RemoveAbnormalOutput => continue,
                                },
                                Err(error) => { failures.insert(round_key(index), error); continue; }
                            };
                            size.add(&local.value, local.reservation.bytes);
                            reservation.absorb(local.reservation);
                            produced.insert(index, local.value);
                        }
                        // Charge punctuation and continued nulls only after a
                        // deterministic wave, never in completion order.
                        if failures.is_empty() {
                            let bytes = size.bytes(*flatten_output);
                            if bytes > MAX_VALUE_BYTES { return Err(capacity()); }
                            if bytes > reservation.bytes { reservation.retain_bytes(bytes - reservation.bytes)?; }
                        }
                    }
                    if let Some(error) = merged_failures(failures) { return Err(error); }
                    let outputs = flatten(produced.into_values().collect(), *flatten_output);
                    let value = Value::Object(serde_json::Map::from_iter([("output".to_owned(), Value::Array(outputs))]));
                    validate_commit(output_schema, &value)?;
                    reservation.commit(&value)?;
                    if cancellation.is_cancelled() { return Err(WorkflowRunError::from_cancellation(cancellation)); }
                    values.insert(node_id.to_owned(), Arc::new(Local { value, reservation: reservation.take() }));
                    Ok(None)
                }
                WorkflowNodeProgram::LoopEnd => {
                    ended = true;
                    Ok(None)
                }
                WorkflowNodeProgram::Assigner { items, types } => {
                    let mut retained_writes = BTreeMap::new();
                    for (item, var_type) in items.iter().zip(types) {
                        let [owner, label] = item.variable.as_slice() else {
                            return Err(WorkflowRunError::InvalidProgram("assigned variable".into()));
                        };
                        // Earlier writes of this node are already visible to later ones.
                        let variables = values.get(owner).ok_or_else(|| WorkflowRunError::InvalidValue("Loop variables are missing".into()))?;
                        let current = variables.value.get(label)
                            .ok_or_else(|| WorkflowRunError::InvalidValue(format!("Loop variable {label:?} is missing")))?;
                        let operand_bytes = item.value.as_ref().map(|value| construction_bytes(value, input, &values)).transpose()?.unwrap_or_default();
                        let operand_lease = LocalReservation::reserve(run, operand_bytes)?;
                        let operand = item.value.as_ref().map(|value| evaluate_value(value, input, &values)).transpose()?;
                        let mut retained = LocalReservation::new(run);
                        let value = assign(item.operation, *var_type, current, operand, &mut retained)?;
                        drop(operand_lease);
                        validate_commit(&var_type.schema(), &value)?;
                        let previous_bytes = variables.reservation.bytes;
                        let bytes = previous_bytes - super::expressions::bounded_value_bytes(current)?
                            + super::expressions::bounded_value_bytes(&value)?;
                        // Reserve the complete copy-on-write owner before cloning it.
                        let mut snapshot = LocalReservation::new(run);
                        snapshot.retain_bytes(previous_bytes.max(bytes))?;
                        let mut updated = variables.value.clone();
                        updated[label.as_str()] = value.clone();
                        snapshot.shrink_to(bytes);
                        values.insert(owner.clone(), Arc::new(Local { value: updated, reservation: snapshot }));
                        retained_writes.insert((owner.clone(), label.clone()), (value, retained));
                    }
                    // The private working copies retire here. Only the final write
                    // to each variable transfers to the graph's merge owner.
                    values.clear();
                    for ((owner, label), (value, retained)) in retained_writes {
                        reservation.absorb(retained);
                        writes.push((owner, label, value));
                    }
                    Ok(None)
                }
                WorkflowNodeProgram::Review { content: parts, actions, timeout_ms } => {
                    let shown = super::review::render_content(parts, |part| evaluate_value(part, input, &values))?;
                    begin_effect()?;
                    let (value, port) = self
                        .review(context, &node_instance, shown, actions, *timeout_ms, cancellation)
                        .await?;
                    selected = port;
                    for successor in block.outgoing[node_id].iter().filter(|edge| edge.port == selected) {
                        self.emit_observability(run, RuntimeEvent::WorkflowBranchSelected {
                            workflow_id: run.program.id.clone(), run_id: run.run_id.clone(),
                            node_id: node_instance.clone(), port: selected.clone(), successor: successor.to.clone(),
                        });
                    }
                    reservation.commit(&value)?;
                    values.insert(node_id.to_owned(), Arc::new(Local { value, reservation: reservation.take() }));
                    Ok(None)
                }
                WorkflowNodeProgram::ReadContent { source, offset, limit } => {
                    let offset = evaluate_value(offset, input, &values)?.as_u64().ok_or_else(|| WorkflowRunError::InvalidValue("invalid content offset".into()))?;
                    let source = match source {
                        super::WorkflowValue::Reference { path } => super::expressions::reference_value(path, input, &values)?,
                        super::WorkflowValue::Literal { value } => value,
                        _ => return Err(WorkflowRunError::InvalidProgram("invalid content source".into())),
                    };
                    let value = context.read_content(super::content::parse(source)?, offset, *limit, cancellation).await?;
                    validate_commit(&super::content::page_schema(), &value)?;
                    reservation.commit(&value)?;
                    let _previous = cancellation.with_active(|| values.insert(node_id.to_owned(), Arc::new(Local { value, reservation: reservation.take() })))
                        .ok_or_else(|| WorkflowRunError::from_cancellation(cancellation))?;
                    Ok(None)
                }
                WorkflowNodeProgram::Template { variables,template } => {
                    let value = super::transform::render_isolated(template,variables,|part| evaluate_value(part,input,&values),cancellation).await?;
                    validate_commit(&super::transform::text_schema(),&value)?;
                    reservation.commit(&value)?;
                    let _previous = cancellation.child_signal().with_active(|| values.insert(node_id.to_owned(), Arc::new(Local { value, reservation: reservation.take() })))
                        .ok_or_else(|| WorkflowRunError::from_cancellation(cancellation))?;
                    Ok(None)
                }
                WorkflowNodeProgram::List {input:source,filter,sort,limit,extract,output_schema} => {
                    let value = super::transform::list(evaluate_value(source,input,&values)?,filter.as_ref(),sort.as_ref(),*limit,extract.as_ref(),|part|evaluate_value(part,input,&values))?;
                    validate_commit(output_schema,&value)?;
                    reservation.commit(&value)?;
                    values.insert(node_id.to_owned(), Arc::new(Local { value, reservation: reservation.take() }));
                    Ok(None)
                }
                WorkflowNodeProgram::Aggregate {groups,grouped,output_schema} => {
                    let mut fields = std::collections::BTreeMap::new();
                    for group in groups {
                        let mut chosen = None;
                        for path in &group.variables {
                            let Some(producer) = path.first() else { return Err(WorkflowRunError::InvalidValue("empty aggregate selector".into())); };
                            let source = if producer == "args" { Some(input) }
                                else if failed_outputs.contains(producer) { None }
                                else { values.get(producer).map(|local| &local.value) };
                            if path[1..].iter().fold(source, |value, key| value.and_then(|value| value.get(key))).is_none() { continue; }
                            chosen = Some(path.clone());
                            break;
                        }
                        let source = super::WorkflowValue::Reference {path:chosen.ok_or_else(|| WorkflowRunError::InvalidValue("aggregate source is missing".into()))?};
                        fields.insert(if *grouped {group.name.clone()}else{"output".into()},if *grouped {super::WorkflowValue::Object {fields:std::collections::BTreeMap::from([("output".into(),source)])}} else {source});
                    }
                    let value = evaluate_value(&super::WorkflowValue::Object {fields},input,&values)?;
                    validate_commit(output_schema,&value)?;
                    reservation.commit(&value)?;
                    values.insert(node_id.to_owned(), Arc::new(Local { value, reservation: reservation.take() }));
                    Ok(None)
                }
                WorkflowNodeProgram::Model(model) => {
                    let mut prompt = Some(super::model::render_prompt(&model.messages, run.program.policy().run.rendered_prompt_bytes as usize, |part| evaluate_value(part, input, &values))?);
                    begin_effect()?;
                    let mut retries = 0;
                    let outcome = loop {
                        let request = if model.retry.is_some_and(|retry| retries < retry.max_retries) {
                            prompt.as_ref().expect("retry prompt").clone()
                        } else {
                            prompt.take().expect("final prompt")
                        };
                        match self.invoke_model(run, context, &node_instance, model, request, cancellation).await {
                            Ok(value) => {
                                // A deterministic local projection error can use the
                                // declared fallback, but must not buy another call.
                                if let Err(error) = bounded_value_bytes(&value) {
                                    if cancellation.is_cancelled() { return Err(WorkflowRunError::from_cancellation(cancellation)); }
                                    if model.on_error.is_stop() { return Err(error); }
                                    break Err(crate::tools::types::ToolExecutionStatus::Failed { error: error.to_string() });
                                }
                                break Ok(value);
                            }
                            // Only a settled failure or timeout is handled;
                            // cancellation and unknown outcomes stop the run.
                            Err(WorkflowRunError::ModelFailed { status: status @ (crate::tools::types::ToolExecutionStatus::Failed { .. } | crate::tools::types::ToolExecutionStatus::TimedOut), .. })
                                if !cancellation.is_cancelled() =>
                            {
                                if let Some(retry) = model.retry && retries < retry.max_retries {
                                    retries += 1;
                                    // Fail promptly when no retry can fit. Siblings may
                                    // consume the last call while we wait, so recheck
                                    // under the run lock when charging the retry.
                                    context.check_workflow_deadline(cancellation);
                                    run.budgets.lock().expect("run budgets").check_model_retry(cancellation)?;
                                    let delay = tokio::time::sleep(std::time::Duration::from_millis(retry.interval_ms.into()));
                                    #[cfg(test)]
                                    if let Some(capability) = &context.agent.workflow_model {
                                        capability.frontier(super::model::ModelFrontier::RetryWait).await;
                                    }
                                    tokio::select! {
                                        biased;
                                        () = cancellation.cancelled() => return Err(WorkflowRunError::from_cancellation(cancellation)),
                                        () = delay => {}
                                    }
                                    context.check_workflow_deadline(cancellation);
                                    let mut budgets = run.budgets.lock().expect("run budgets");
                                    budgets.admit_model_retry(cancellation)?;
                                    self.read_model.update(&run.run_id, |view| view.model_calls_consumed = budgets.model_calls);
                                    continue;
                                }
                                break Err(status);
                            }
                            Err(error) => return Err(error),
                        }
                    };
                    let (value, schema) = match outcome {
                        Ok(value) => (value, model.output.schema()),
                        Err(status) => match &model.on_error {
                            super::WorkflowModelErrorStrategy::Stop => {
                                return Err(WorkflowRunError::ModelFailed { node: node_instance.to_string(), status });
                            }
                            super::WorkflowModelErrorStrategy::DefaultValue { text, structured_output } => {
                                (super::defaults::model_value(text, structured_output.as_ref()), model.output.schema())
                            }
                            super::WorkflowModelErrorStrategy::FailBranch => {
                                let (kind, message) = match status {
                                    crate::tools::types::ToolExecutionStatus::TimedOut => ("timed_out", "Model call timed out".to_owned()),
                                    crate::tools::types::ToolExecutionStatus::Failed { error } => ("failed", error),
                                    _ => unreachable!("only handled statuses reach the strategy"),
                                };
                                selected = WorkflowPort::Fail;
                                (serde_json::json!({"error_type": kind, "error_message": message}), super::WorkflowModelErrorStrategy::error_schema())
                            }
                        },
                    };
                    validate_commit(&schema, &value)?;
                    context.authorize_content(&schema, &value, cancellation).await?;
                    let mut value = value;
                    if !model.classes.is_empty() {
                        let class_id = value.get("structured_output").and_then(|v| v.get("class_id")).and_then(Value::as_str).ok_or_else(|| WorkflowRunError::InvalidValue("Classifier returned no class ID".into()))?;
                        let class = model.classes.iter().find(|class| class.id == class_id).ok_or_else(|| WorkflowRunError::InvalidValue("Classifier returned an unknown class ID".into()))?;
                        selected = WorkflowPort::case(class_id);
                        let name = super::model::render_parts(&class.description, |part| evaluate_value(part, input, &values))?;
                        value = serde_json::json!({"class_id":class.id,"class_name":name,"class_label":class.label,"usage":value["usage"]});
                        validate_commit(&super::transform::classifier_result_schema(), &value)?;
                        for successor in block.outgoing[node_id].iter().filter(|edge| edge.port == selected) {
                            self.emit_observability(run, RuntimeEvent::WorkflowBranchSelected {workflow_id:run.program.id.clone(),run_id:run.run_id.clone(),node_id:node_instance.clone(),port:selected.clone(),successor:successor.to.clone()});
                        }
                    }
                    reservation.commit(&value)?;
                    #[cfg(test)]
                    if let Some(capability) = &context.agent.workflow_model {
                        capability.frontier(super::model::ModelFrontier::BeforeCommit).await;
                    }
                    // Share the ancestor cancellation gate with the sole
                    // local value insertion. A late settled answer cannot
                    // become a successful node after cancellation won.
                    let _previous = cancellation.child_signal().with_active(|| values.insert(node_id.to_owned(), Arc::new(Local { value, reservation: reservation.take() })))
                        .ok_or_else(|| WorkflowRunError::from_cancellation(cancellation))?;
                    Ok(None)
                }
                WorkflowNodeProgram::Tool {
                    selector,
                    arguments,
                    result,
                    retry,
                    on_error,
                } => {
                    let arguments = arguments.evaluate(input, &values)?;
                    begin_effect()?;
                    let mut retries = 0;
                    // Only a proven-settled failure or timeout is retried or
                    // handled; anything else is projected and stops as before.
                    let outcome = loop {
                        // Every retry gets a fresh channel. Native diagnostics
                        // and the Workflow's complete stdout have distinct owners.
                        let stdout = result.stdout_capture(selector);
                        let (native, settled) = self
                            .invoke_tool(run, context, &node_instance, selector, &arguments, stdout.clone(), retries, cancellation)
                            .await?;
                        let projected = async {
                            let value = result.project(&native, &node_instance, stdout.as_ref(), context, cancellation).await?;
                            context.authorize_content(&result.schema(), &value, cancellation).await?;
                            Ok::<_, WorkflowRunError>(value)
                        }.await;
                        let output_error = native.status == crate::tools::types::ToolExecutionStatus::Success && projected.is_err();
                        let handled = settled && !cancellation.is_cancelled()
                            && (output_error || matches!(native.status, crate::tools::types::ToolExecutionStatus::Failed { .. } | crate::tools::types::ToolExecutionStatus::TimedOut));
                        if !handled {
                            break Ok(projected?);
                        }
                        if let Some(retry) = retry && retries < retry.max_retries
                            && (!output_error || matches!(result, super::tool::WorkflowToolProjection::Code { .. })) {
                            retries += 1;
                            tokio::select! {
                                biased;
                                () = cancellation.cancelled() => return Err(WorkflowRunError::from_cancellation(cancellation)),
                                () = tokio::time::sleep(std::time::Duration::from_millis(retry.interval_ms.into())) => {}
                            }
                            context.check_workflow_deadline(cancellation);
                            if cancellation.is_cancelled() { return Err(WorkflowRunError::from_cancellation(cancellation)); }
                            continue;
                        }
                        if on_error.is_stop() { break Ok(projected?); }
                        break Err(if output_error { crate::tools::types::ToolExecutionStatus::Failed { error: super::bound_workflow_diagnostic(projected.unwrap_err().to_string()) } } else { native.status });
                    };
                    let (value, schema) = match (outcome, on_error) {
                        (Ok(value), _) => (value, result.schema()),
                        (Err(_), super::WorkflowValueErrorStrategy::DefaultValue { value }) => {
                            let schema = result.schema();
                            context.authorize_content(&schema, value, cancellation).await?;
                            (value.clone(), schema)
                        }
                        (Err(status), _) => {
                            let (kind, message) = match status {
                                crate::tools::types::ToolExecutionStatus::Failed { error } => ("failed", super::bound_workflow_diagnostic(error)),
                                _ => ("timed_out", "Tool call timed out".to_owned()),
                            };
                            selected = WorkflowPort::Fail;
                            (serde_json::json!({"error_type": kind, "error_message": message}), super::WorkflowModelErrorStrategy::error_schema())
                        }
                    };
                    validate_commit(&schema, &value)?;
                    self.read_model.node(&node_instance, |view| {
                        view.checks_passed = value.get("passed").and_then(Value::as_bool);
                    });
                    reservation.commit(&value)?;
                    // Physical settlement precedes this sole local commit.
                    // The value reports what the leaf observed, not a
                    // durable certification of current workspace bytes.
                    let _previous = cancellation.with_active(|| values.insert(node_id.to_owned(), Arc::new(Local { value, reservation: reservation.take() })))
                        .ok_or_else(|| WorkflowRunError::from_cancellation(cancellation))?;
                    Ok(None)
                }
                WorkflowNodeProgram::Agent(agent) => {
                    let task = super::model::render_parts(&agent.task, |part| evaluate_value(part, input, &values))?;
                    begin_effect()?;
                    let child = self
                        .admit_agent(
                            run,
                            context,
                            task,
                            &node_instance,
                            agent,
                            cancellation,
                        )
                        .await?;
                    // Only a proven-settled child's own failure or deadline is
                    // handled; cancellation, unknown outcomes and unproven
                    // termination stop the run.
                    let failure = match self.settle_agent(run, child, &node_instance, agent, cancellation).await {
                        Ok(value) => Ok(value),
                        Err(WorkflowRunError::ChildFailed { detail, .. }) if !agent.on_error.is_stop() && !cancellation.is_cancelled() => Err(("failed", detail)),
                        Err(WorkflowRunError::ChildOutcome { status: crate::tools::types::ToolExecutionStatus::TimedOut, .. })
                            if !agent.on_error.is_stop() && !cancellation.is_cancelled() => Err(("timed_out", "Agent run timed out".to_owned())),
                        Err(error) => return Err(error),
                    };
                    let (value, schema) = match (failure, &agent.on_error) {
                        (Ok(value), _) => (value, agent.value_schema()),
                        (Err(_), super::WorkflowValueErrorStrategy::DefaultValue { value }) => (value.clone(), agent.value_schema()),
                        (Err((kind, message)), _) => {
                            selected = WorkflowPort::Fail;
                            (serde_json::json!({"error_type": kind, "error_message": message}), super::WorkflowModelErrorStrategy::error_schema())
                        }
                    };
                    validate_commit(&schema, &value)?;
                    context.authorize_content(&schema, &value, cancellation).await?;
                    // As a Branch, a routed Agent records which exit it chose.
                    if selected != WorkflowPort::Fail && !agent.routes.is_empty() {
                        selected = super::WorkflowAgentProgram::chosen_route(&value);
                        for successor in block.outgoing[node_id].iter().filter(|edge| edge.port == selected) {
                            self.emit_observability(run, RuntimeEvent::WorkflowBranchSelected {
                                workflow_id: run.program.id.clone(), run_id: run.run_id.clone(),
                                node_id: node_instance.clone(), port: selected.clone(), successor: successor.to.clone(),
                            });
                        }
                    }
                    reservation.commit(&value)?;
                    values.insert(node_id.to_owned(), Arc::new(Local { value, reservation: reservation.take() }));
                    Ok(None)
                }
                WorkflowNodeProgram::Branch { cases } => {
                    selected = WorkflowPort::False;
                    for case in cases {
                        if super::expressions::evaluate_condition(&case.condition, input, &values, |bytes| LocalReservation::reserve(run, bytes))? {
                            selected = WorkflowPort::case(&case.id);
                            break;
                        }
                    }
                    for successor in block.outgoing[node_id].iter().filter(|edge| edge.port == selected) {
                        self.emit_observability(run, RuntimeEvent::WorkflowBranchSelected {
                            workflow_id: run.program.id.clone(), run_id: run.run_id.clone(),
                            node_id: node_instance.clone(), port: selected.clone(), successor: successor.to.clone(),
                        });
                    }
                    Ok(None)
                }
                WorkflowNodeProgram::Return { output } => {
                    let value = evaluate_value(output, input, &values)?;
                    validate_commit(&block.output_schema, &value)?;
                    Ok(Some(value))
                }
            }
        })
        .await
        .and_then(|returned| {
            let returned = match returned {
                Some(value) => {
                    reservation.commit(&value)?;
                    Some(Local { value, reservation: reservation.take() })
                }
                None => None,
            };
            Ok(NodeCompletion { value: values.remove(node_id), returned, port: selected, ended, writes, reservation })
        });
        if effect_started && let Some(effects) = &run.effects {
            effects.finish(&node_instance)?;
        }
        // An Assigner's success is not final until the graph accepts its writes.
        if started && !(result.is_ok() && matches!(node, WorkflowNodeProgram::Assigner { .. })) {
            self.record_node_output(run, &node_instance, &result);
            self.settle_node(run, node_instance, outcome(&result));
        }
        result
    }

    fn settle_node(
        &self,
        run: &WorkflowRun,
        instance: WorkflowNodeInstance,
        outcome: WorkflowExecutionOutcome,
    ) {
        self.read_model.node(&instance, |view| {
            view.state = WorkflowState::Settled { outcome };
        });
        self.emit_observability(run, RuntimeEvent::WorkflowNodeSettled { instance, outcome });
    }

    fn record_node_input(
        &self,
        run: &WorkflowRun,
        instance: &WorkflowNodeInstance,
        node: &WorkflowNodeProgram,
        input: &Value,
        values: &Variables,
    ) {
        #[derive(serde::Serialize)]
        struct Scope<'a> {
            args: &'a Value,
            variables: TraceVariables<'a>,
        }
        self.emit_observability(
            run,
            RuntimeEvent::WorkflowNodeInputRecorded {
                instance: instance.clone(),
                kind: WorkflowInstanceView::started(instance, node).kind,
                value: node_trace_json(&Scope {
                    args: input,
                    variables: TraceVariables(values),
                }),
            },
        );
    }

    fn record_node_output(
        &self,
        run: &WorkflowRun,
        instance: &WorkflowNodeInstance,
        result: &Result<NodeCompletion, WorkflowRunError>,
    ) {
        #[derive(serde::Serialize)]
        struct Output<'a> {
            value: Option<&'a Value>,
            returned: Option<&'a Value>,
            port: &'a WorkflowPort,
        }
        let value = match result {
            Ok(output) => node_trace_json(&Output {
                value: output.value.as_ref().map(|local| &local.value),
                returned: output.returned.as_ref().map(|local| &local.value),
                port: &output.port,
            }),
            Err(error) => node_trace_json(&error.execution_status()),
        };
        self.emit_observability(
            run,
            RuntimeEvent::WorkflowNodeOutputRecorded {
                instance: instance.clone(),
                value,
            },
        );
    }
}

/// Diagnostic capture cannot exceed a bounded body or alter execution admission.
fn node_trace_json(value: &impl serde::Serialize) -> Option<String> {
    rustx_types::observation::bounded::bounded_bytes(value, 65_536)
        .and_then(|bytes| String::from_utf8(bytes).ok())
}
struct TraceVariables<'a>(&'a Variables);
impl serde::Serialize for TraceVariables<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(
            self.0
                .iter()
                .filter(|(name, _)| name.as_str() != "args")
                .map(|(name, local)| (name, &local.value)),
        )
    }
}

struct NodeCompletion {
    value: Option<Arc<Local>>,
    returned: Option<Local>,
    port: WorkflowPort,
    /// An Exit Loop node ran.
    ended: bool,
    /// Loop variables an Assigner wrote: owner, label and value.
    writes: Vec<(String, String, Value)>,
    reservation: LocalReservation,
}

/// Every admitted failure participates in deterministic certainty aggregation.
fn merged_failures(failures: BTreeMap<String, WorkflowRunError>) -> Option<WorkflowRunError> {
    match failures.len() {
        0 => None,
        1 => failures.into_values().next(),
        _ => Some(WorkflowRunError::NodesFailed { failures }),
    }
}

fn round_key(index: usize) -> String {
    format!("iteration {:010}", index + 1)
}

/// Only business-value failures and confirmed native failures are tolerable.
/// Admission, interaction authority, cancellation and settlement failures propagate.
fn round_failed(error: &WorkflowRunError) -> bool {
    use crate::tools::types::ToolExecutionStatus as Status;
    match error {
        WorkflowRunError::NodesFailed { failures } => {
            !failures.is_empty() && failures.values().all(round_failed)
        }
        WorkflowRunError::ToolFailed { status, .. }
        | WorkflowRunError::ModelFailed { status, .. }
        | WorkflowRunError::ChildOutcome { status, .. } => {
            matches!(status, Status::Failed { .. } | Status::TimedOut)
        }
        WorkflowRunError::InvalidValue(_)
        | WorkflowRunError::InvalidOutput(_)
        | WorkflowRunError::ChildFailed { .. } => true,
        _ => false,
    }
}

/// An Iteration output is always a reference. Move a private producer's
/// selected field out of the body, or copy a shared outer value against the
/// reservation made before this round was admitted.
fn export_round(
    mut graph: GraphOutcome,
    path: &[String],
    mut copy: LocalReservation,
) -> Result<Local, WorkflowRunError> {
    let source = graph
        .values
        .remove(&path[0])
        .ok_or_else(|| WorkflowRunError::UncommittedReference(path.to_vec()))?;
    if copy.bytes != 0 {
        let value = path[1..]
            .iter()
            .try_fold(&source.value, |v, key| v.get(key))
            .ok_or_else(|| WorkflowRunError::UncommittedReference(path.to_vec()))?
            .clone();
        copy.commit(&value)?;
        return Ok(Local {
            value,
            reservation: copy,
        });
    }
    let mut local = Arc::try_unwrap(source)
        .map_err(|_| WorkflowRunError::InvalidProgram("Iteration export still shared".into()))?;
    if path.len() > 1 {
        let selected = path[1..]
            .iter()
            .try_fold(&mut local.value, |v, key| v.get_mut(key))
            .ok_or_else(|| WorkflowRunError::UncommittedReference(path.to_vec()))?
            .take();
        local.value = selected;
        local.reservation.commit(&local.value)?;
    }
    Ok(local)
}

fn dynamic_reservations(node: &WorkflowNodeProgram) -> bool {
    matches!(
        node,
        WorkflowNodeProgram::Loop { .. }
            | WorkflowNodeProgram::Iteration { .. }
            | WorkflowNodeProgram::Assigner { .. }
            | WorkflowNodeProgram::Branch { .. }
    )
}

/// This estimate determines concurrency only. A single round always gets to
/// run against actual liveness, even if the estimate includes disjoint paths.
fn round_working_set(body: &WorkflowBlockProgram, scope: &Variables) -> usize {
    let mut peak = 0usize;
    for node in body.nodes.values() {
        if dynamic_reservations(node) {
            return usize::MAX;
        }
        let scratch = scratch_bytes(node, scope).unwrap_or(MAX_VALUE_BYTES);
        peak = peak.saturating_add(scratch + result_bound(node));
    }
    peak
}

/// Running encoded sizes include array separators. Flattening is only valid
/// if every non-null export is an array, which may change on a later round.
#[derive(Clone, Copy, Default)]
struct IterationSize {
    regular: usize,
    flat: usize,
    arrays: bool,
    scalar: bool,
}
impl IterationSize {
    fn add(&mut self, value: &Value, bytes: usize) {
        self.regular += if value.is_null() { 4 } else { bytes } + 1;
        match value {
            Value::Array(items) => {
                self.arrays = true;
                if !items.is_empty() {
                    self.flat += bytes - 1;
                }
            }
            Value::Null => {}
            _ => self.scalar = true,
        }
    }
    fn bytes(&self, flatten: bool) -> usize {
        let items = if flatten && self.arrays && !self.scalar {
            self.flat
        } else {
            self.regular
        };
        br#"{"output":[]}"#.len() + items.saturating_sub(1)
    }
}

/// As Dify: when every round that produced a value produced an array,
/// their items form one array.
fn flatten(outputs: Vec<Value>, flatten: bool) -> Vec<Value> {
    let produced = || outputs.iter().filter(|output| !output.is_null());
    if !flatten || produced().next().is_none() || !produced().all(Value::is_array) {
        return outputs;
    }
    outputs
        .into_iter()
        .flat_map(|output| match output {
            Value::Array(items) => items,
            Value::Null => Vec::new(),
            other => vec![other],
        })
        .collect()
}

/// Charge growing arrays before cloning the current value or extending it.
fn reserve_array_write(
    operation: super::WorkflowWriteMode,
    current: &Value,
    operand: Option<&Value>,
    reservation: &mut LocalReservation,
) -> Result<bool, WorkflowRunError> {
    use super::WorkflowWriteMode as Mode;
    let array_bytes = match operation {
        Mode::Append => Some(
            super::expressions::bounded_value_bytes(current)?
                + operand
                    .map(super::expressions::bounded_value_bytes)
                    .transpose()?
                    .unwrap_or(0)
                + usize::from(current.as_array().is_some_and(|items| !items.is_empty())),
        ),
        Mode::Extend => Some(
            super::expressions::bounded_value_bytes(current)?
                + operand
                    .map(super::expressions::bounded_value_bytes)
                    .transpose()?
                    .unwrap_or(2)
                    .saturating_sub(2)
                + usize::from(
                    current.as_array().is_some_and(|items| !items.is_empty())
                        && operand
                            .and_then(Value::as_array)
                            .is_some_and(|items| !items.is_empty()),
                ),
        ),
        Mode::RemoveFirst | Mode::RemoveLast => {
            Some(super::expressions::bounded_value_bytes(current)?)
        }
        _ => None,
    };
    if let Some(bytes) = array_bytes {
        reservation.retain_bytes(bytes)?;
    }
    Ok(array_bytes.is_some())
}

/// One Variable Assigner write, as Dify's operations.
fn assign(
    operation: super::WorkflowWriteMode,
    var_type: super::WorkflowVarType,
    current: &Value,
    operand: Option<Value>,
    reservation: &mut LocalReservation,
) -> Result<Value, WorkflowRunError> {
    use super::WorkflowWriteMode as Mode;
    let number = |value: &Value| {
        value
            .as_f64()
            .ok_or_else(|| WorkflowRunError::InvalidValue("arithmetic needs numbers".into()))
    };
    let arithmetic = |apply: fn(f64, f64) -> Option<f64>| -> Result<Value, WorkflowRunError> {
        let operand = operand
            .as_ref()
            .ok_or_else(|| WorkflowRunError::InvalidProgram("operand".into()))?;
        let result = apply(number(current)?, number(operand)?)
            .filter(|result| result.is_finite())
            .ok_or_else(|| {
                WorkflowRunError::InvalidValue("the arithmetic has no finite result".into())
            })?;
        // Keep integers integral, as JSON numbers.
        #[allow(clippy::cast_possible_truncation)]
        Ok(if result.fract() == 0.0 && result.abs() < 9.0e15 {
            serde_json::json!(result as i64)
        } else {
            serde_json::json!(result)
        })
    };
    let array = || match current.clone() {
        Value::Array(items) => Ok(items),
        _ => Err(WorkflowRunError::InvalidValue(
            "the variable is not an array".into(),
        )),
    };
    let precharged = reserve_array_write(operation, current, operand.as_ref(), reservation)?;
    let value = match operation {
        Mode::Overwrite | Mode::Set => {
            operand.ok_or_else(|| WorkflowRunError::InvalidProgram("operand".into()))?
        }
        Mode::Clear => var_type.empty(),
        Mode::Append => {
            let mut items = array()?;
            items.push(operand.ok_or_else(|| WorkflowRunError::InvalidProgram("operand".into()))?);
            Value::Array(items)
        }
        Mode::Extend => {
            let mut items = array()?;
            match operand {
                Some(Value::Array(more)) => items.extend(more),
                _ => {
                    return Err(WorkflowRunError::InvalidValue(
                        "extend needs an array".into(),
                    ));
                }
            }
            Value::Array(items)
        }
        Mode::RemoveFirst => {
            let mut items = array()?;
            if !items.is_empty() {
                items.remove(0);
            }
            Value::Array(items)
        }
        Mode::RemoveLast => {
            let mut items = array()?;
            items.pop();
            Value::Array(items)
        }
        Mode::Increment => arithmetic(|left, right| Some(left + right))?,
        Mode::Decrement => arithmetic(|left, right| Some(left - right))?,
        Mode::Multiply => arithmetic(|left, right| Some(left * right))?,
        Mode::Divide => arithmetic(|left, right| (right != 0.0).then(|| left / right))?,
    };
    let bytes = super::expressions::bounded_value_bytes(&value)?;
    if precharged {
        reservation.shrink_to(bytes);
    } else {
        reservation.retain_bytes(bytes)?;
    }
    Ok(value)
}

pub(super) fn validate_commit(schema: &Value, value: &Value) -> Result<(), WorkflowRunError> {
    let validator = jsonschema::Validator::new(schema)
        .map_err(|error| WorkflowRunError::InvalidValue(error.to_string()))?;
    if !validator.is_valid(value) {
        return Err(WorkflowRunError::InvalidValue(
            "block commit violates frozen schema".into(),
        ));
    }
    super::content::visit(schema, value, &mut |_| {})
}

pub(super) fn outcome<T>(result: &Result<T, WorkflowRunError>) -> WorkflowExecutionOutcome {
    match result {
        Ok(_) => WorkflowExecutionOutcome::Completed,
        Err(error) => match error.execution_status() {
            crate::tools::types::ToolExecutionStatus::Cancelled { .. } => {
                WorkflowExecutionOutcome::Cancelled
            }
            crate::tools::types::ToolExecutionStatus::Denied { .. } => {
                WorkflowExecutionOutcome::Denied
            }
            crate::tools::types::ToolExecutionStatus::TimedOut => {
                WorkflowExecutionOutcome::TimedOut
            }
            crate::tools::types::ToolExecutionStatus::OutcomeUnknown { .. } => {
                WorkflowExecutionOutcome::OutcomeUnknown
            }
            _ => WorkflowExecutionOutcome::Failed,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::workflow::{MAX_LOCAL_BYTES, WorkflowId, WorkflowProgram, test_instance};
    use std::sync::Arc;

    #[test]
    fn nested_sibling_limit_errors_are_never_handled_as_business_failures() {
        for limit in [
            super::super::WorkflowLimit::ModelCalls,
            super::super::WorkflowLimit::Agents,
        ] {
            let error = WorkflowRunError::NodesFailed {
                failures: BTreeMap::from([
                    (
                        "a".into(),
                        WorkflowRunError::InvalidValue("business failure".into()),
                    ),
                    (
                        "b".into(),
                        WorkflowRunError::NodesFailed {
                            failures: BTreeMap::from([
                                ("first".into(), WorkflowRunError::LimitExceeded(limit)),
                                ("second".into(), WorkflowRunError::LimitExceeded(limit)),
                            ]),
                        },
                    ),
                ]),
            };
            assert!(!round_failed(&error));
        }
    }

    #[test]
    fn model_call_limit_is_independent_of_agent_and_step_allowances() {
        let signal = crate::runtime::cancellation::CancellationSignal::new();
        let cancellation = crate::runtime::cancellation::ExecutionCancellation::detached(
            signal,
            crate::runtime::types::CancellationReason::UserRequested,
        );
        let mut budgets = RunBudgets::default();
        budgets.policy.model_calls = 301;
        for _ in 0..300 {
            budgets.admit(StepCharge::Model, &cancellation).unwrap();
        }
        budgets.admit_model_retry(&cancellation).unwrap();
        assert_eq!(budgets.steps, 300);
        assert_eq!(budgets.agents, 0);
        let before = (budgets.steps, budgets.agents, budgets.model_calls);
        assert_eq!(
            budgets.admit(StepCharge::Model, &cancellation),
            Err(WorkflowRunError::LimitExceeded(
                super::super::WorkflowLimit::ModelCalls
            ))
        );
        assert_eq!((budgets.steps, budgets.agents, budgets.model_calls), before);
        budgets.admit(StepCharge::Agent, &cancellation).unwrap();
        assert_eq!(
            (budgets.agents, budgets.model_calls),
            (1, budgets.policy.model_calls as usize)
        );
    }

    #[test]
    fn shared_admission_counts_agents_separately_and_rejection_commits_nothing() {
        let signal = crate::runtime::cancellation::CancellationSignal::new();
        let cancellation = crate::runtime::cancellation::ExecutionCancellation::detached(
            signal.clone(),
            crate::runtime::types::CancellationReason::UserRequested,
        );
        let mut budgets = RunBudgets::default();
        budgets.policy.agent_runs = 300;
        for _ in 0..budgets.policy.agent_runs as usize {
            budgets.admit(StepCharge::Agent, &cancellation).unwrap();
        }
        budgets.admit(StepCharge::StepOnly, &cancellation).unwrap();
        let before = (budgets.steps, budgets.agents);
        assert_eq!(
            budgets.admit(StepCharge::Agent, &cancellation),
            Err(WorkflowRunError::LimitExceeded(
                super::super::WorkflowLimit::Agents
            ))
        );
        assert_eq!((budgets.steps, budgets.agents), before);
        signal.cancel();
        assert!(
            budgets
                .admit(StepCharge::StepOnly, &cancellation)
                .unwrap_err()
                .is_cancelled()
        );
        assert_eq!((budgets.steps, budgets.agents), before);
    }

    #[test]
    fn retained_budget_is_shared_and_released_only_with_private_state() {
        assert_eq!(
            schema_value_bound(&serde_json::json!({"type":"object","const":{"value":1}})),
            MAX_VALUE_BYTES,
            "numerically equal JSON encodings can have different serialized lengths"
        );
        let definition = serde_json::from_value(serde_json::json!({
            "description":"budget fixture", "block": {
                "input":{"type":"object"},"nodes": {"workflow_start":{"type":"start"},"done":{"type":"return","outputs":[]}},"edges": [{"from":"workflow_start","to":"done"}],}
        })).unwrap();
        let program = Arc::new(
            WorkflowProgram::compile(WorkflowId::parse("budget").unwrap(), definition).unwrap(),
        );
        let run = WorkflowRun::new(program, test_instance("budget", "done").block.run);
        assert_eq!(run.budgets.lock().unwrap().reserved_bytes, MAX_LOCAL_BYTES);
        let value = serde_json::json!("x".repeat(MAX_VALUE_BYTES - 2));
        let mut scopes = Vec::new();
        for _ in 0..MAX_LOCAL_BYTES / MAX_VALUE_BYTES {
            let mut scope = LocalReservation::new(&run);
            scope.retain(&value).unwrap();
            scopes.push(scope);
        }
        assert_eq!(run.budgets.lock().unwrap().retained_bytes, MAX_LOCAL_BYTES);
        let mut nested = LocalReservation::new(&run);
        assert_eq!(
            nested.retain(&value),
            Err(WorkflowRunError::LimitExceeded(
                super::super::WorkflowLimit::RetainedData
            )),
            "child scope cannot reset aggregate counter"
        );
        assert_eq!(nested.bytes, 0, "rejected reservation commits nothing");
        drop(scopes.pop());
        nested.retain(&value).unwrap();
        drop(nested);
        drop(scopes);
        assert_eq!(
            run.budgets.lock().unwrap().retained_bytes,
            0,
            "private state retirement releases every byte"
        );
    }
}
