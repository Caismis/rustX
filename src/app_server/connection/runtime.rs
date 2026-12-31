use std::sync::Arc;

use super::Route;
use crate::app_server::host::AppServerHost;
use crate::app_server::protocol::{ErrorData, Method, MethodResult, RpcError, UserInputBlock};
use crate::app_server::rpc_error::{
    client_error, domain, model_selection_error, session_error, source_read_error,
};
use crate::local_runtime::session_controller::SessionController;
use crate::runtime_client::types::{RuntimeClientError, RuntimeClientResult};

async fn artifact_read(
    host: &AppServerHost,
    authority: Arc<crate::runtime_client::host::ClientInner>,
    agent: Option<crate::runtime::identity::AgentId>,
    id: crate::runtime::ArtifactId,
    continuation: Option<crate::app_server::protocol::ArtifactContinuation>,
) -> Result<MethodResult, RpcError> {
    use crate::app_server::protocol::ArtifactPage;
    use base64::Engine as _;
    let file = tokio::task::spawn_blocking(move || match agent {
        Some(agent) => authority.agent_artifact_read(&agent, &id),
        None => authority.artifact_read(&id),
    })
    .await
    .map_err(|_| domain(ErrorData::OperationFailed))?
    .map_err(client_error)?;
    let version = file.version();
    let offset = if let Some(request) = continuation {
        let offset = request
            .offset
            .parse::<u64>()
            .map_err(|_| domain(ErrorData::InvalidParams))?;
        if request.version != version || request.offset != offset.to_string() || offset > file.len {
            return Err(domain(ErrorData::InvalidParams));
        }
        if let Some(name) = request.download_name {
            if offset != 0 {
                return Err(domain(ErrorData::InvalidParams));
            }
            let download = crate::app_server::archive_download::prepare_artifact(host, file, &name)
                .await
                .map_err(|_| domain(ErrorData::OperationFailed))?;
            return Ok(MethodResult::ArtifactDownload { download });
        }
        offset
    } else {
        0
    };
    tokio::task::spawn_blocking(move || {
        let bytes = file
            .read_range(offset, 65_536)
            .map_err(|_| domain(ErrorData::OperationFailed))?;
        let page = (offset != 0 || file.len != bytes.len() as u64).then(|| ArtifactPage {
            version,
            offset: offset.to_string(),
            bytes: file.len.to_string(),
        });
        Ok(MethodResult::ArtifactBytes {
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
            page,
        })
    })
    .await
    .map_err(|_| domain(ErrorData::OperationFailed))?
}

#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
pub(super) async fn dispatch_runtime(
    method: Method,
    route: Arc<Route>,
    authority: Arc<crate::runtime_client::host::ClientInner>,
    changed: Arc<tokio::sync::Notify>,
    sessions: SessionController,
    manager: crate::local_runtime::session_runtime_manager::SessionRuntimeManager,
    configuration: Option<
        crate::local_runtime::session_runtime_manager::ConfigurationObservationSource,
    >,
    upload_host: AppServerHost,
    observation_cancel: Option<crate::app_server::admission::ObservationControl>,
    workflow_documents: Arc<crate::app_server::workflow_documents::WorkflowDocuments>,
) -> Result<MethodResult, RpcError> {
    match method {
        Method::ConversationChanges {
            attempt_id, offset, ..
        } => Ok(MethodResult::WorkspaceChanges {
            summary: match authority.workspace_changes() {
                Some(records) => records.page(&attempt_id, offset).await,
                None => None,
            },
        }),
        Method::ConversationChangeDiff {
            attempt_id, index, ..
        } => {
            let comparison = match authority.workspace_changes() {
                Some(records) => records
                    .comparison(&attempt_id, index)
                    .await
                    .map_err(|_| domain(ErrorData::OperationFailed))?,
                None => None,
            };
            Ok(MethodResult::WorkspaceChangeDiff { comparison })
        }
        Method::ConfigurationGet { target } => {
            let projection = tokio::task::spawn_blocking(move || {
                let view = configuration
                    .as_ref()
                    .and_then(|source| source.read(&manager, &target.session_id))
                    .ok_or("configuration source unavailable".to_owned())?;
                crate::local_runtime::configuration::effective_observation::bounded(&view)
            })
            .await
            .map_err(|_| domain(ErrorData::OperationFailed))?
            .map_err(|error| source_read_error(&error))?;
            Ok(MethodResult::EffectiveConfiguration {
                projection: Box::new(projection),
            })
        }
        Method::ConfigurationValueRead {
            target,
            reference,
            offset,
            max_bytes,
        } => {
            let chunk = tokio::task::spawn_blocking(move || {
                let view = configuration
                    .as_ref()
                    .and_then(|source| source.read(&manager, &target.session_id))
                    .ok_or("configuration source unavailable".to_owned())?;
                crate::local_runtime::configuration::effective_observation::read(
                    &view, &reference, offset, max_bytes,
                )
            })
            .await
            .map_err(|_| domain(ErrorData::OperationFailed))?
            .map_err(|error| source_read_error(&error))?;
            Ok(MethodResult::ConfigurationValueChunk { chunk })
        }
        Method::ConfigurationPage {
            target,
            revision,
            field,
            offset,
            limit,
        } => {
            let page = tokio::task::spawn_blocking(move || {
                let view = configuration
                    .as_ref()
                    .and_then(|source| source.read(&manager, &target.session_id))
                    .ok_or("configuration source unavailable".to_owned())?;
                crate::local_runtime::configuration::effective_observation::page(
                    &view, &revision, field, offset, limit,
                )
            })
            .await
            .map_err(|_| domain(ErrorData::OperationFailed))?
            .map_err(|error| source_read_error(&error))?;
            Ok(MethodResult::ConfigurationPage { page })
        }
        Method::AgentArtifactRead {
            agent_id,
            artifact_id,
            continuation,
            ..
        } => {
            artifact_read(
                &upload_host,
                authority,
                Some(agent_id),
                artifact_id,
                continuation,
            )
            .await
        }
        Method::ArtifactRead {
            artifact_id,
            continuation,
            ..
        } => artifact_read(&upload_host, authority, None, artifact_id, continuation).await,
        Method::SessionUploadPrepare {
            target: _,
            operation_id,
            files,
        } => {
            let transfer = crate::app_server::upload_transfer::prepare(
                &upload_host,
                route,
                operation_id,
                files,
            )
            .await
            .map_err(|_| domain(ErrorData::InvalidParams))?;
            Ok(MethodResult::UploadPrepared { transfer })
        }
        Method::SessionUploadStatus {
            target,
            operation_id,
        } => {
            let outcome = crate::app_server::upload_transfer::status(
                &upload_host,
                &target.session_id,
                &operation_id,
            )
            .await
            .map_err(|_| domain(ErrorData::InvalidParams))?;
            Ok(MethodResult::UploadStatus { outcome })
        }
        Method::ModelGet { target: _ } => read_domain(authority, "model".into()).await,
        Method::ModelCatalog { target: _ } => {
            read_domain(authority, "model_catalog.models".into()).await
        }
        Method::ModelSet {
            target,
            config,
            recover_unavailable_auxiliary,
        } => {
            let (_, settings_revision) = manager
                .set_model_with_recovery(
                    &target.session_id,
                    *config,
                    recover_unavailable_auxiliary.unwrap_or_default(),
                )
                .await
                .map_err(model_selection_error)?;
            Ok(MethodResult::ModelSet { settings_revision })
        }
        Method::ModelSelect { target, choice } => {
            let (_, settings_revision) = manager
                .select_catalog_model(&target.session_id, choice)
                .await
                .map_err(model_selection_error)?;
            Ok(MethodResult::ModelSet { settings_revision })
        }
        Method::Capability { target: _ } => read_domain(authority, "capabilities".into()).await,
        Method::Projections { after, limit, .. } => {
            native_result(authority.projection_page(after, limit))
        }
        Method::Trace {
            target: _,
            records,
            before,
            limit,
        } => native_result(authority.trace_page(before, limit, records)),
        Method::TraceLive {
            request_id,
            tool,
            after,
            ..
        } => Ok(MethodResult::TraceLive {
            observation: authority
                .trace_live(request_id.as_ref(), tool.as_ref(), after)
                .await,
        }),
        Method::TraceDetail {
            target: _,
            record_id,
        } => native_result(authority.trace_detail(record_id)),
        Method::TraceLocateWorkflow { run_id, .. } => {
            native_result(authority.trace_locate_workflow(run_id).await)
        }
        Method::AgentTraceLocateWorkflow {
            agent_id, run_id, ..
        } => native_result(
            authority
                .agent_trace_locate_workflow(&agent_id, run_id)
                .await,
        ),
        Method::TraceLocateTool { locator, .. } => {
            native_result(authority.trace_locate_tool(locator).await)
        }
        Method::Goal {
            control: crate::goal::GoalControl::Show,
            ..
        } => read_domain(authority, "goal".into()).await,
        Method::Goal { target: _, control } => match authority.goal_control(control) {
            Err(RuntimeClientError::InvalidRequest { message }) => {
                Err(super::super::rpc_error::goal_refusal(&message))
            }
            result => native_result(result),
        },
        Method::SupervisedJobs { offset, .. } => native_result(
            tokio::task::spawn_blocking(move || authority.supervised_jobs(offset))
                .await
                .map_err(|_| domain(ErrorData::OperationFailed))?,
        ),
        Method::JobStatus { job_id, .. } => {
            read_domain(authority, format!("jobs.{}", job_id.as_str())).await
        }
        Method::JobList {
            active_only,
            cursor,
            ..
        } => native_result(
            tokio::task::spawn_blocking(move || authority.job_list(active_only, cursor.as_deref()))
                .await
                .map_err(|_| domain(ErrorData::OperationFailed))?,
        ),
        Method::JobCancel { job_id, .. } => native_result(authority.job_cancel_intent(&job_id)),
        Method::AgentObserve {
            agent_id, after, ..
        } => {
            let control = observation_cancel.expect("Observe owns synchronous request admission");
            let read = authority.agent_observe_with_deadline(&agent_id, after, control.deadline);
            let cancel = control.cancel;
            {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => Err(domain(ErrorData::ObservationCancelled)),
                    result = read => native_result(result),
                }
            }
        }
        Method::AgentAnswer {
            agent_id,
            activation_id,
            ..
        } => native_result(authority.agent_answer(&agent_id, &activation_id).await),
        Method::AgentStatus { agent_id, .. } => native_result(
            tokio::task::spawn_blocking(move || authority.agent_status(&agent_id))
                .await
                .map_err(|_| domain(ErrorData::OperationFailed))?,
        ),
        Method::AgentList { .. } => read_domain(authority, "agents".into()).await,
        Method::AgentSendMessage {
            target,
            agent_id,
            message,
            attachments,
        } => {
            authority.agent_status(&agent_id).map_err(client_error)?;
            let uploads = manager
                .session_controller()
                .uploaded_content(&target.session_id, &attachments)
                .await
                .map_err(|_| domain(ErrorData::InvalidParams))?;
            let references = uploads
                .into_iter()
                .filter_map(|block| match block {
                    crate::message::types::UserContentBlock::UploadedFile(file) => Some(file),
                    _ => None,
                })
                .collect();
            native_result(
                authority
                    .agent_send_message(&agent_id, message, references)
                    .await,
            )
        }
        Method::AgentInterrupt { agent_id, .. } => {
            native_result(authority.agent_interrupt_intent(&agent_id))
        }
        Method::AgentStatistics { agent_id, .. } => {
            native_result(authority.agent_statistics(&agent_id).await)
        }
        Method::AgentTrace {
            agent_id,
            before,
            limit,
            records,
            ..
        } => native_result(
            authority
                .agent_trace(&agent_id, before, limit, records)
                .await,
        ),
        Method::AgentTraceDetail {
            agent_id,
            record_id,
            ..
        } => native_result(authority.agent_trace_detail(&agent_id, record_id).await),
        Method::AgentTraceLocateTool {
            agent_id, locator, ..
        } => native_result(authority.agent_trace_locate_tool(&agent_id, locator).await),
        Method::AgentTranscript {
            agent_id,
            at,
            limit,
            ..
        } => match authority.agent_transcript_window(&agent_id, &at, limit) {
            Err(RuntimeClientError::RuntimeFailure { .. }) => {
                Err(domain(ErrorData::AgentHistoryUnavailable { agent_id }))
            }
            result => result
                .map(|window| MethodResult::TranscriptWindow { window })
                .map_err(client_error),
        },
        Method::AgentTurns {
            agent_id,
            offset,
            limit,
            ..
        } => match authority.agent_turns(&agent_id, offset, limit) {
            Err(RuntimeClientError::RuntimeFailure { .. }) => {
                Err(domain(ErrorData::AgentHistoryUnavailable { agent_id }))
            }
            result => result
                .map(|page| MethodResult::ConversationTurns { page })
                .map_err(client_error),
        },
        Method::CompactContext { .. }
        | Method::JobWait { .. }
        | Method::JobOutput { .. }
        | Method::JobKill { .. }
        | Method::AgentWait { .. } => {
            unreachable!("native tails are admitted by the connection owner")
        }
        Method::SessionBoundaries {
            target: _,
            offset,
            limit,
        } => {
            let (surface_revision, boundaries, next_offset) = authority
                .user_message_boundaries(offset, limit)
                .map_err(client_error)?;
            Ok(MethodResult::Boundaries {
                surface_revision,
                boundaries,
                next_offset,
            })
        }
        Method::InteractionValueRead {
            interaction,
            path,
            offset,
            max_bytes,
            ..
        } => native_result(
            authority
                .interaction_value_read_async(&interaction, &path, (offset, max_bytes))
                .await,
        ),
        Method::ConversationCheckpointValueRead {
            target: _,
            agent_id,
            cut,
            domain: collection,
            item_offset,
            path,
            offset,
            max_bytes,
        } => {
            if path.len() > 32 || path.iter().any(|part| part.len() > 256) || collection.len() > 256
            {
                return Err(domain(ErrorData::InvalidParams));
            }
            let chunk = if let Some(agent_id) = agent_id {
                authority
                    .agent_checkpoint_value_read(
                        &agent_id,
                        &cut,
                        &collection,
                        item_offset,
                        &path,
                        (offset, max_bytes),
                    )
                    .await
            } else {
                authority
                    .checkpoint_value_read_async(
                        &cut,
                        &collection,
                        item_offset,
                        &path,
                        (offset, max_bytes),
                    )
                    .await
            }
            .map_err(client_error)?;
            Ok(MethodResult::CheckpointValueChunk { chunk })
        }
        Method::ConversationContentRead {
            target: _,
            agent_id,
            content_ref,
            offset,
            max_bytes,
        } => {
            let chunk = if let Some(agent_id) = agent_id {
                authority
                    .agent_content_read(&agent_id, &content_ref, offset, max_bytes)
                    .await
            } else {
                tokio::task::spawn_blocking(move || {
                    authority.content_read(&content_ref, offset, max_bytes)
                })
                .await
                .map_err(|_| domain(ErrorData::OperationFailed))?
            }
            .map_err(client_error)?;
            Ok(MethodResult::ContentChunk { chunk })
        }
        Method::ConversationCheckpointPage {
            target: _,
            agent_id,
            cut,
            domain: collection,
            offset,
            limit,
        } => {
            let page = if let Some(agent_id) = agent_id {
                authority
                    .agent_checkpoint_page(&agent_id, &cut, &collection, offset, limit)
                    .await
            } else {
                authority
                    .checkpoint_page_async(&cut, &collection, offset, limit)
                    .await
            }
            .map_err(client_error)?;
            Ok(MethodResult::CheckpointPage { page })
        }
        Method::ConversationWorkflowRunSnapshotHeader {
            target: _,
            agent_id,
            cut,
            run_id,
        } => {
            let resolved = resolve_runtime_run_snapshot(
                &authority,
                &workflow_documents,
                agent_id,
                cut,
                run_id,
            )
            .await?;
            Ok(MethodResult::WorkflowRunSnapshotHeader {
                header: resolved.map(|(header, _)| header),
            })
        }
        Method::ConversationWorkflowTraceNode {
            target: _,
            agent_id,
            cut,
            instance,
        } => {
            let node = if let Some(agent_id) = agent_id {
                authority
                    .agent_workflow_trace_node(&agent_id, &cut, instance)
                    .await
            } else {
                tokio::task::spawn_blocking(move || authority.workflow_trace_node(&cut, &instance))
                    .await
                    .map_err(|_| domain(ErrorData::OperationFailed))?
            }
            .map_err(client_error)?;
            Ok(MethodResult::WorkflowTraceNode { node })
        }
        Method::ConversationWorkflowRunSnapshotChunk {
            target: _,
            agent_id,
            cut,
            run_id,
            offset,
            limit,
        } => {
            if limit == 0
                || limit > crate::runtime::workflow::WORKFLOW_SNAPSHOT_CHUNK_BYTES
                || offset > 9_007_199_254_740_991
            {
                return Err(domain(ErrorData::InvalidParams));
            }
            let Some((_, wire_bytes)) = resolve_runtime_run_snapshot(
                &authority,
                &workflow_documents,
                agent_id,
                cut,
                run_id,
            )
            .await?
            else {
                return Ok(MethodResult::WorkflowRunSnapshotChunk { chunk: None });
            };
            let chunk =
                crate::app_server::workflow_documents::WorkflowDocuments::slice_run_snapshot_chunk(
                    &wire_bytes,
                    offset,
                    limit,
                )?;
            Ok(MethodResult::WorkflowRunSnapshotChunk { chunk: Some(chunk) })
        }
        Method::SessionCheckpoint {
            target: _,
            trace_records,
        } => {
            let checkpoint = tokio::task::spawn_blocking(move || {
                authority.checkpoint_with_trace(&trace_records)
            })
            .await
            .map_err(|_| domain(ErrorData::OperationFailed))?
            .map_err(client_error)?;
            Ok(MethodResult::Checkpoint {
                checkpoint: Box::new(checkpoint),
            })
        }
        Method::SessionSubscribe {
            target: _,
            after_cursor,
        } => {
            let journal_through = authority.subscription_journal_frontier();
            let registration = route.registration.replace(
                || {
                    route
                        .attachment
                        .subscribe_view(after_cursor)
                        .map_err(client_error)
                },
                #[cfg(test)]
                after_cursor,
            )?;
            changed.notify_one();
            Ok(MethodResult::Subscribed {
                registration_id: registration.id,
                target: route.target.clone(),
                after_cursor,
                journal_through: (journal_through != 0).then_some(journal_through),
            })
        }
        method @ (Method::TurnStart { .. }
        | Method::TurnSteer { .. }
        | Method::InboundQueue { .. }) => {
            let (target, content, expected, queued, input_id) = match method {
                Method::TurnStart {
                    target,
                    content,
                    input_id,
                } => (target, content, None, false, input_id),
                Method::TurnSteer {
                    target,
                    content,
                    expected_turn_id,
                    input_id,
                } => (target, content, Some(expected_turn_id), false, input_id),
                Method::InboundQueue {
                    target,
                    content,
                    input_id,
                } => (target, content, None, true, input_id),
                _ => unreachable!("input methods"),
            };
            let receipts: Vec<_> = content
                .iter()
                .filter_map(|block| match block {
                    UserInputBlock::Upload(receipt) => Some(receipt.clone()),
                    UserInputBlock::Text(_) => None,
                })
                .collect();
            let mut uploads = sessions
                .uploaded_content(&target.session_id, &receipts)
                .await
                .map_err(session_error)?
                .into_iter();
            let mut canonical = Vec::with_capacity(content.len());
            for block in content {
                match block {
                    UserInputBlock::Text(text) => {
                        canonical.push(crate::message::types::UserContentBlock::Text(text));
                    }
                    UserInputBlock::Upload(_) => {
                        canonical.push(uploads.next().expect("validated receipt collection"));
                    }
                }
            }
            let owner = route
                .attachment
                .with_control_authority(|owner| Ok(owner.clone()))
                .map_err(client_error)?;
            let vetted = owner
                .vet_turn(&canonical, expected.as_ref(), &input_id, queued)
                .await
                .map_err(client_error)?;
            if queued {
                let result = route
                    .attachment
                    .with_control_authority(|owner| owner.queue_inbound(canonical, &input_id));
                if result.is_err() {
                    owner
                        .discard_vetted_input(vetted.as_ref())
                        .map_err(client_error)?;
                }
                return native_result(result);
            }
            let admission = route.attachment.with_control_authority(|owner| {
                owner.admit_turn(canonical, expected.as_ref(), &input_id, vetted.as_ref())
            });
            if admission.is_err() {
                owner
                    .discard_vetted_input(vetted.as_ref())
                    .map_err(client_error)?;
            }
            let admission = admission.map_err(client_error)?;
            let turn_id =
                tokio::time::timeout(std::time::Duration::from_secs(30), admission.attempt)
                    .await
                    .map_err(|_| domain(ErrorData::OutcomeUnknown))?
                    .map_err(|_| domain(ErrorData::OutcomeUnknown))?;
            Ok(MethodResult::TurnInputAccepted {
                turn_id,
                disposition: if admission.started {
                    crate::app_server::protocol::TurnInputDisposition::Started
                } else {
                    crate::app_server::protocol::TurnInputDisposition::Steered
                },
                message_id: admission.accepted.message_id,
                inbound_sequence: admission.accepted.inbound_sequence,
            })
        }
        Method::InboundSubmissionLookup { input_id, .. } => Ok(MethodResult::InboundSubmission {
            acceptance: authority.lookup_input(&input_id).map_err(client_error)?,
            gate: authority
                .hook_input_lookup(&input_id)
                .map_err(client_error)?,
        }),
        Method::InboundEdit {
            edit_id,
            expected,
            text,
            ..
        } => {
            let correlation =
                crate::durable::hooks::edit_correlation(&edit_id).ok_or_else(|| {
                    client_error(RuntimeClientError::InvalidRequest {
                        message: "invalid queued edit ID".into(),
                    })
                })?;
            let owner = route
                .attachment
                .with_control_authority(|owner| Ok(owner.clone()))
                .map_err(client_error)?;
            let vetted = owner
                .vet_edit(&expected, &text, correlation.clone())
                .await
                .map_err(client_error)?;
            let result = route
                .attachment
                .with_control_authority(|owner| owner.edit_pending(&expected, &text, &correlation));
            if !matches!(
                result,
                Ok(crate::durable::PendingMutationOutcome::Applied { .. })
            ) {
                owner
                    .discard_vetted_input(vetted.as_ref())
                    .map_err(client_error)?;
            }
            Ok(MethodResult::InboundMutation {
                outcome: result.map_err(client_error)?,
            })
        }
        Method::InboundRemove {
            target: _,
            expected,
        } => Ok(MethodResult::InboundMutation {
            outcome: authority.remove_pending(&expected).map_err(client_error)?,
        }),
        Method::InboundSteer {
            expected_turn_id,
            scope,
            ..
        } => Ok(MethodResult::InboundMutation {
            outcome: authority
                .steer_queued(&expected_turn_id, &scope)
                .map_err(client_error)?,
        }),
        Method::TurnCancel { turn_id, .. } => native_result(
            route
                .attachment
                .with_control_authority(|owner| owner.interrupt_turn(&turn_id)),
        ),
        _ => Err(domain(ErrorData::OperationFailed)),
    }
}

async fn read_domain(
    authority: Arc<crate::runtime_client::host::ClientInner>,
    collection: String,
) -> Result<MethodResult, RpcError> {
    native_result(
        tokio::task::spawn_blocking(move || authority.domain_page(&collection, 0, 32))
            .await
            .map_err(|_| {
                domain(ErrorData::ObservationUnavailable {
                    diagnostic: "domain materialization interrupted".into(),
                })
            })?,
    )
}

#[allow(
    clippy::too_many_lines,
    reason = "Keep the single native-result carrier mapping together"
)]
pub(super) fn native_result(
    result: Result<RuntimeClientResult, RuntimeClientError>,
) -> Result<MethodResult, RpcError> {
    Ok(match result.map_err(client_error)? {
        RuntimeClientResult::DomainPage { page } => MethodResult::DomainPage { page },
        RuntimeClientResult::CheckpointValueChunk { chunk } => {
            MethodResult::CheckpointValueChunk { chunk }
        }
        RuntimeClientResult::InteractionValueChunk {
            interaction,
            path,
            offset,
            bytes_base64,
            readable_end,
            next_offset,
        } => MethodResult::InteractionValueChunk {
            interaction,
            path,
            offset,
            bytes_base64,
            readable_end,
            next_offset,
        },
        RuntimeClientResult::InteractionFields { .. } => {
            return Err(domain(ErrorData::OperationFailed));
        }
        RuntimeClientResult::ContextCompacted { compaction } => {
            MethodResult::ContextCompacted { compaction }
        }
        RuntimeClientResult::ContextCompactionSkipped => MethodResult::ContextCompactionSkipped,
        RuntimeClientResult::ProjectionPage { page } => MethodResult::Projections { page },
        RuntimeClientResult::TracePage { page, refreshed } => {
            MethodResult::Trace { page, refreshed }
        }
        RuntimeClientResult::TraceWorkflowLocation { location } => {
            MethodResult::TraceWorkflowLocation { location }
        }
        RuntimeClientResult::TraceToolLocation { location } => {
            MethodResult::TraceToolLocation { location }
        }
        RuntimeClientResult::TranscriptPage { .. } => {
            unreachable!("App Server transcript reads use cut-bound windows")
        }
        RuntimeClientResult::TranscriptWindow { window } => {
            MethodResult::TranscriptWindow { window: *window }
        }
        RuntimeClientResult::ConversationTurns { page } => MethodResult::ConversationTurns { page },
        RuntimeClientResult::GoalMutation { reference } => MethodResult::GoalMutation { reference },
        RuntimeClientResult::SupervisedJobs { jobs, next_offset } => {
            MethodResult::SupervisedJobs { jobs, next_offset }
        }
        RuntimeClientResult::JobOutput { result } => MethodResult::JobOutput { result },
        RuntimeClientResult::JobKill { result } => MethodResult::JobKill { result },
        RuntimeClientResult::JobPage { page } => MethodResult::JobPage { page },
        RuntimeClientResult::JobCancellationAccepted { job_id } => {
            MethodResult::JobCancellationAccepted { job_id }
        }
        RuntimeClientResult::AgentInterruptionAccepted {
            agent_id,
            activation_id,
        } => MethodResult::AgentInterruptionAccepted {
            agent_id,
            activation_id,
        },
        RuntimeClientResult::JobOutcome { job_id, state } => {
            MethodResult::JobOutcome { job_id, state }
        }
        RuntimeClientResult::AgentObserve { observation } => {
            MethodResult::AgentObserve { observation }
        }
        RuntimeClientResult::AgentAnswer { receipt } => MethodResult::AgentAnswer { receipt },
        RuntimeClientResult::AgentStatistics { metrics } => {
            MethodResult::AgentStatistics { metrics }
        }
        RuntimeClientResult::AgentMessage { accepted } => MethodResult::AgentMessage {
            agent_id: accepted.agent_id,
            activation_id: accepted.activation_id,
            resumed: accepted.resumed,
        },
        RuntimeClientResult::AgentWait {
            agent_id,
            activation_id,
            outcome,
        } => MethodResult::AgentWait {
            agent_id,
            activation_id,
            outcome,
        },

        RuntimeClientResult::InboundAccepted {
            message_id,
            inbound_sequence,
        } => MethodResult::InboundAccepted {
            message_id,
            inbound_sequence,
        },
        RuntimeClientResult::AttemptCancellationAccepted { attempt_id } => {
            MethodResult::CancellationAccepted { attempt_id }
        }
        RuntimeClientResult::InteractionResponseAccepted { interaction } => {
            MethodResult::InteractionSettled { interaction }
        }

        _ => return Err(domain(ErrorData::OperationFailed)),
    })
}

async fn resolve_runtime_run_snapshot(
    authority: &Arc<crate::runtime_client::host::ClientInner>,
    workflow_documents: &Arc<crate::app_server::workflow_documents::WorkflowDocuments>,
    agent_id: Option<crate::runtime::identity::AgentId>,
    cut: Option<crate::observation::cut::ViewSources>,
    run_id: crate::runtime::workflow::WorkflowRunId,
) -> Result<
    Option<(
        crate::runtime::workflow::WorkflowRunSnapshotHeader,
        Arc<Vec<u8>>,
    )>,
    RpcError,
> {
    if agent_id.is_some() && cut.is_none() {
        return Err(domain(ErrorData::InvalidParams));
    }
    let header_authority = authority.clone();
    let header_agent = agent_id.clone();
    let header_cut = cut.clone();
    let header_run = run_id.clone();
    let db_header = tokio::task::spawn_blocking(move || match header_agent {
        Some(agent) => header_authority.agent_workflow_run_snapshot_header(
            &agent,
            header_cut.as_ref().expect("checked above"),
            &header_run,
        ),
        None => header_authority.workflow_run_snapshot_header(header_cut.as_ref(), &header_run),
    })
    .await
    .map_err(|_| domain(ErrorData::OperationFailed))?
    .map_err(client_error)?;

    let Some(db_header) = db_header else {
        return Ok(None);
    };
    if let Some(hit) = workflow_documents.get_cached_run_snapshot(&db_header)? {
        return Ok(Some(hit));
    }

    let doc_authority = authority.clone();
    let loaded = tokio::task::spawn_blocking(move || match agent_id {
        Some(agent) => doc_authority.agent_workflow_run_snapshot_document(
            &agent,
            cut.as_ref().expect("checked above"),
            &run_id,
        ),
        None => doc_authority.workflow_run_snapshot_document(cut.as_ref(), &run_id),
    })
    .await
    .map_err(|_| domain(ErrorData::OperationFailed))?
    .map_err(client_error)?;

    let Some((header, document)) = loaded else {
        return Ok(None);
    };
    workflow_documents
        .put_run_snapshot(header, &document)
        .map(Some)
}

#[cfg(test)]
mod tests {
    #[test]
    fn job_publication_abandonment_preserves_typed_failure_and_identity() {
        let job_id = crate::runtime::identity::ToolExecutionId::new(
            "exec_0199c989-03a0-7000-8000-000000000001",
        );
        let error = super::native_result(Err(
            crate::runtime_client::types::RuntimeClientError::JobPublicationAbandoned {
                job_id: job_id.clone(),
            },
        ))
        .unwrap_err();
        assert_eq!(
            error.data,
            Some(super::ErrorData::JobPublicationAbandoned {
                job_id: job_id.to_string()
            })
        );
        assert!(error.message.contains("no durable terminal result"));
    }

    #[test]
    fn supervised_job_refusals_preserve_the_requested_job() {
        use crate::runtime_client::types::RuntimeClientError;
        let job_id = crate::runtime::identity::JobId::FIRST;
        let unknown =
            super::native_result(Err(RuntimeClientError::UnknownJob { job_id })).unwrap_err();
        assert_eq!(
            unknown.data,
            Some(super::ErrorData::UnknownJob {
                job_id: "1000".into()
            })
        );
        let abandoned =
            super::native_result(Err(RuntimeClientError::SupervisedJobPublicationAbandoned {
                job_id,
            }))
            .unwrap_err();
        assert_eq!(
            abandoned.data,
            Some(super::ErrorData::JobPublicationAbandoned {
                job_id: "1000".into()
            })
        );
        let unconfirmed = super::native_result(Err(RuntimeClientError::JobSettlementUnconfirmed {
            job_id,
            message: "containment unconfirmed".into(),
        }))
        .unwrap_err();
        assert_eq!(
            unconfirmed.data,
            Some(super::ErrorData::JobSettlementUnconfirmed { job_id })
        );
        assert_eq!(unconfirmed.message, "containment unconfirmed");
    }

    #[test]
    fn job_listing_preserves_bounded_page_metadata_on_the_wire() {
        use crate::app_server::protocol::{JsonRpcVersion, RequestId, Response, Success};
        for cursor in [Some("opaque".to_string()), None] {
            let page = crate::runtime_client::snapshot::RuntimeClientJobPage {
                jobs: Vec::new(),
                matched: 9_007_199_254_740_993,
                returned: 0,
                limit: 64,
                truncated: cursor.is_some(),
                next_cursor: cursor.clone(),
            };
            let result = super::native_result(Ok(
                crate::runtime_client::types::RuntimeClientResult::JobPage { page },
            ))
            .unwrap();
            let response = Response::Success(Box::new(Success {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::String("jobs".into()),
                result,
            }));
            let value = serde_json::to_value(&response).unwrap();
            assert_eq!(value["result"]["type"], "job_page");
            let page = &value["result"]["page"];
            assert_eq!(page["matched"], "9007199254740993");
            assert_eq!(page["truncated"], cursor.is_some());
            assert_eq!(page.get("next_cursor"), Some(&serde_json::json!(cursor)));
            assert_eq!(serde_json::from_value::<Response>(value).unwrap(), response);
        }
    }
}
