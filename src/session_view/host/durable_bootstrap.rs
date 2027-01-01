use crate::observation::head::ViewCompaction;
use crate::session_view::event::ViewOutcome;
use crate::session_view::projection::PreparedDurableToolReading;
use crate::session_view::snapshot::{ViewAttempt, ViewAttemptPhase, ViewContext};
use rustx_session::StoreError;
use rustx_session::observation::{
    ObservationReadCut, TraceBootstrapFact as B, TraceFactData as D, TraceFactHeader,
    TraceFactKind as K, TraceFactQuery, TraceFactScope,
};

pub(super) struct DurableReading {
    pub attempt: Option<ViewAttempt>,
    pub context: ViewContext,
    pub tool_content: Vec<PreparedDurableToolReading>,
}
fn latest(
    store: &rustx_session::SessionReader,
    cut: &ObservationReadCut,
    kinds: Vec<K>,
    scope: TraceFactScope,
    limit: usize,
) -> Result<Vec<TraceFactHeader>, StoreError> {
    store.observation_trace_facts(
        cut,
        &TraceFactQuery {
            scope,
            kinds,
            before: None,
            after: 0,
            ascending: false,
            limit,
        },
    )
}
fn same_attempt(
    left: &crate::observation::trace::TraceLocation,
    right: &crate::observation::trace::TraceLocation,
) -> bool {
    left.attempt_id
        .as_ref()
        .is_some_and(|id| right.attempt_id.as_ref() == Some(id))
        || left
            .attempt_id_source
            .as_ref()
            .is_some_and(|source| right.attempt_id_source.as_ref() == Some(source))
}
pub(super) fn read(
    store: &rustx_session::SessionReader,
    cut: &ObservationReadCut,
) -> Result<DurableReading, StoreError> {
    let mut reading = DurableReading {
        attempt: None,
        context: ViewContext::default(),
        tool_content: Vec::new(),
    };
    read_compaction(store, cut, &mut reading.context)?;
    let Some(start) = latest(store, cut, vec![K::AttemptStarted], TraceFactScope::All, 1)?.pop()
    else {
        return Ok(reading);
    };
    let summary = store.observation_execution_at(cut, start.sequence)?;
    let mut attempt = ViewAttempt {
        attempt_id: start.location.attempt_id.clone(),
        attempt_id_source: start.location.attempt_id_source.clone(),
        phase: ViewAttemptPhase::Incomplete,
        turn: 0,
        last_usage: None,
        in_flight: None,
        foreground: Vec::new(),
        model: None,
        execution_settings: None,
    };
    if let Some(terminal) = latest(
        store,
        cut,
        vec![
            K::AttemptCompleted,
            K::AttemptFailed,
            K::AttemptCancelled,
            K::AttemptTimedOut,
            K::AttemptLimitExceeded,
        ],
        TraceFactScope::Owner {
            anchor_sequence: start.sequence,
        },
        1,
    )?
    .pop()
    {
        attempt.phase = ViewAttemptPhase::Settled {
            outcome: terminal_outcome(store, cut, &terminal, &summary)?,
        };
    }
    for kind in [K::TurnStarted, K::ModelRequestCompleted] {
        let scope = if kind == K::ModelRequestCompleted {
            TraceFactScope::Agent
        } else {
            TraceFactScope::All
        };
        if let Some(fact) = latest(store, cut, vec![kind], scope, 1)?.pop()
            && same_attempt(&start.location, &fact.location)
        {
            if let Some(B::Turn { number }) = fact.bootstrap {
                attempt.turn = number;
            }
            if let D::Terminal(terminal) = fact.fact {
                attempt.last_usage = terminal.usage;
            }
        }
    }
    read_tools(store, cut, &start, &mut attempt, &mut reading.tool_content)?;
    reading.attempt = Some(attempt);
    Ok(reading)
}
fn field(
    store: &rustx_session::SessionReader,
    cut: &ObservationReadCut,
    sequence: u64,
    name: &str,
) -> Result<crate::observation::tool::JournalFieldRef, StoreError> {
    let path = vec!["event".into(), name.into()];
    let chunk = store.event_value_read(sequence, cut.read.journal, &path, 0, 1)?;
    Ok(crate::observation::tool::JournalFieldRef {
        sequence,
        path,
        encoded_bytes: chunk.readable_end,
    })
}
fn terminal_outcome(
    store: &rustx_session::SessionReader,
    cut: &ObservationReadCut,
    terminal: &TraceFactHeader,
    summary: &rustx_session::observation::AttemptExecutionSummary,
) -> Result<ViewOutcome, StoreError> {
    let missing = || StoreError::Storage("historical native terminal reading unavailable".into());
    Ok(match terminal.kind {
        K::AttemptCompleted => ViewOutcome::Completed {
            finish_reason: summary.finish_reason.clone().ok_or_else(missing)?,
            finish_reason_deferred: summary.finish_reason_deferred,
            finish_reason_source: summary
                .finish_reason_deferred
                .then(|| field(store, cut, terminal.sequence, "finish_reason"))
                .transpose()?,
        },
        K::AttemptFailed => ViewOutcome::Failed {
            error: summary.failure.clone().ok_or_else(missing)?,
            error_deferred: summary.failure_deferred,
            error_source: if summary.failure_deferred {
                if summary.failure_readable_end == 0 {
                    return Err(missing());
                }
                Some(crate::observation::tool::JournalFieldRef {
                    sequence: terminal.sequence,
                    path: vec!["normalized_failure".into()],
                    encoded_bytes: summary.failure_readable_end,
                })
            } else {
                None
            },
        },
        K::AttemptTimedOut => ViewOutcome::TimedOut,
        K::AttemptCancelled => match terminal.bootstrap {
            Some(B::AttemptCancelled { reason }) => ViewOutcome::Cancelled { reason },
            _ => return Err(missing()),
        },
        K::AttemptLimitExceeded => match terminal.bootstrap {
            Some(B::AttemptLimited { limit }) => ViewOutcome::LimitExceeded { limit },
            _ => return Err(missing()),
        },
        _ => return Err(missing()),
    })
}
fn read_compaction(
    store: &rustx_session::SessionReader,
    cut: &ObservationReadCut,
    context: &mut ViewContext,
) -> Result<(), StoreError> {
    context.occupancy = store.observation_occupancy(cut.read.journal)?;
    let committed = read_latest_compaction(store, cut)?;
    if let Some(witness) = store.latest_foreground_compaction(cut.read.journal)? {
        if witness.source_unavailable {
            return Err(StoreError::InvalidReference(
                "compaction observation witness unavailable".into(),
            ));
        }
        match witness.event_kind.as_str() {
            "compaction_started" | "compaction_chunk_accepted" => {
                context.compaction_progress =
                    read_compaction_progress(store, witness.sequence, witness.value)?;
                context.compaction_in_progress = false;
            }
            "compaction_failed"
                if committed
                    .as_ref()
                    .is_none_or(|(sequence, _)| *sequence < witness.sequence) =>
            {
                context.compaction_error = witness
                    .value
                    .get("error")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
            }
            _ => {}
        }
    }
    context.compaction_operations = store
        .latest_compaction_operations(cut.read.journal)?
        .into_iter()
        .map(
            |status| crate::session_view::snapshot::ViewCompactionOperation {
                status,
                live: false,
            },
        )
        .collect();
    if let Some((_, compaction)) = committed {
        context.latest_compaction = Some(compaction);
        context.compaction_count = 1;
    }
    Ok(())
}

fn read_compaction_progress(
    store: &rustx_session::SessionReader,
    sequence: u64,
    value: serde_json::Value,
) -> Result<Option<rustx_events::context::operation::ViewCompactionProgress>, StoreError> {
    use rustx_events::context::operation::CompactionMode;
    use rustx_events::context::operation::ViewCompactionProgress;
    use rustx_events::types::RuntimeEvent;

    let event = serde_json::from_value(value).map_err(|_| {
        StoreError::InvalidReference("invalid compaction observation witness".into())
    })?;
    Ok(match event {
        RuntimeEvent::CompactionStarted { operation_id, mode }
            if mode != CompactionMode::Proactive =>
        {
            Some(ViewCompactionProgress {
                operation_id,
                mode,
                accepted_fragments: 0,
                source_manifest: None,
                generation: None,
            })
        }
        RuntimeEvent::CompactionChunkAccepted {
            operation_id,
            accepted_fragments,
            source_manifest,
            generation,
        } => {
            let mode = store.compaction_start_mode_before(&operation_id, sequence)?;
            (mode != CompactionMode::Proactive).then_some(ViewCompactionProgress {
                operation_id,
                mode,
                accepted_fragments,
                source_manifest: Some(source_manifest),
                generation,
            })
        }
        RuntimeEvent::CompactionStarted { .. } => None,
        _ => {
            return Err(StoreError::InvalidReference(
                "invalid compaction observation family".into(),
            ));
        }
    })
}

pub(super) fn read_latest_compaction(
    store: &rustx_session::SessionReader,
    cut: &ObservationReadCut,
) -> Result<Option<(u64, ViewCompaction)>, StoreError> {
    Ok(latest(
        store,
        cut,
        vec![K::CompactionCompleted],
        TraceFactScope::All,
        1,
    )?
    .pop()
    .and_then(|fact| match fact.bootstrap {
        Some(B::CompactionCompleted { reading }) => Some((fact.sequence, reading.compaction)),
        _ => None,
    }))
}
fn read_tools(
    store: &rustx_session::SessionReader,
    cut: &ObservationReadCut,
    start: &TraceFactHeader,
    attempt: &mut ViewAttempt,
    content: &mut Vec<PreparedDurableToolReading>,
) -> Result<(), StoreError> {
    for fact in latest(
        store,
        cut,
        vec![K::ToolCallRequested, K::ToolExecutionStarted],
        TraceFactScope::All,
        32,
    )?
    .into_iter()
    .rev()
    {
        if !same_attempt(&start.location, &fact.location) {
            continue;
        }
        let (D::ToolRequest {
            occurrence: Some(occurrence),
            ..
        }
        | D::ToolStart {
            occurrence: Some(occurrence),
            ..
        }) = fact.fact
        else {
            return Err(StoreError::Storage(
                "historical Tool occurrence unavailable".into(),
            ));
        };
        let locator = rustx_observation::content::CanonicalContentLocator::ByLedgerPosition {
            position: occurrence.ledger_position,
        };
        let page = store.transcript_tool_headers(
            cut,
            &locator,
            u64::from(occurrence.block_index.get()),
            1,
        )?;
        let header = page
            .headers
            .first()
            .filter(|header| header.association.block_index == occurrence.block_index)
            .ok_or_else(|| StoreError::Storage("historical Tool header unavailable".into()))?;
        let view = crate::observation::tool::foreground(&page, header)
            .map_err(|_| StoreError::Storage("historical Tool reading unavailable".into()))?;
        content.push(PreparedDurableToolReading {
            occurrence: view.occurrence.clone(),
            content: crate::observation::tool::content(header, &view),
            collections: crate::observation::tool::collections(header),
        });
        attempt.foreground.push(view);
    }
    Ok(())
}
