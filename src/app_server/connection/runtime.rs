use std::sync::Arc;

use super::Route;
use crate::app_server::host::AppServerHost;
use crate::app_server::protocol::{ErrorData, Method, MethodResult, RpcError};
use crate::app_server::rpc_error::{
    client_error, domain, model_selection_error, source_read_error,
};
use crate::session_view::types::ViewError;

async fn artifact_read(
    host: &AppServerHost,
    authority: Arc<crate::session_view::host::ClientInner>,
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
    authority: Arc<crate::session_view::host::ClientInner>,
    changed: Arc<tokio::sync::Notify>,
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
        Method::Projections { after, limit, .. } => authority
            .projection_page(after, limit)
            .map(|page| MethodResult::Projections { page })
            .map_err(client_error),
        Method::Trace {
            target: _,
            records,
            before,
            limit,
        } => authority
            .trace_page(before, limit, records)
            .map(|value| MethodResult::Trace {
                page: value.page,
                refreshed: value.refreshed,
            })
            .map_err(client_error),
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
        } => authority
            .trace_detail(record_id)
            .map(|page| MethodResult::DomainPage { page })
            .map_err(client_error),
        Method::TraceLocateWorkflow { run_id, .. } => authority
            .trace_locate_workflow(run_id)
            .await
            .map(|location| MethodResult::TraceWorkflowLocation { location })
            .map_err(client_error),
        Method::AgentTraceLocateWorkflow {
            agent_id, run_id, ..
        } => authority
            .agent_trace_locate_workflow(&agent_id, run_id)
            .await
            .map(|location| MethodResult::TraceWorkflowLocation { location })
            .map_err(client_error),
        Method::TraceLocateTool { locator, .. } => authority
            .trace_locate_tool(locator)
            .await
            .map(|location| MethodResult::TraceToolLocation { location })
            .map_err(client_error),
        Method::Goal {
            control: rustx_events::goal_lifecycle::GoalControl::Show,
            ..
        } => read_domain(authority, "goal".into()).await,
        Method::Goal { target: _, control } => match authority.goal_control(control) {
            Err(ViewError::InvalidRequest { message }) => {
                Err(super::super::rpc_error::goal_refusal(&message))
            }
            result => result
                .map(|view| MethodResult::GoalMutation {
                    reference: view.current.map(|goal| goal.reference),
                })
                .map_err(client_error),
        },
        Method::SupervisedJobs { offset, .. } => {
            tokio::task::spawn_blocking(move || authority.supervised_jobs(offset))
                .await
                .map_err(|_| domain(ErrorData::OperationFailed))?
                .map(|value| MethodResult::SupervisedJobs {
                    jobs: value.jobs,
                    next_offset: value.next_offset,
                })
                .map_err(client_error)
        }
        Method::JobStatus { job_id, .. } => {
            read_domain(authority, format!("jobs.{}", job_id.as_str())).await
        }
        Method::JobList {
            active_only,
            cursor,
            ..
        } => {
            tokio::task::spawn_blocking(move || authority.job_list(active_only, cursor.as_deref()))
                .await
                .map_err(|_| domain(ErrorData::OperationFailed))?
                .map(|page| MethodResult::JobPage { page })
                .map_err(client_error)
        }
        Method::JobCancel { job_id, .. } => authority
            .job_cancel_intent(&job_id)
            .map(|job_id| MethodResult::JobCancellationAccepted { job_id })
            .map_err(client_error),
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
                    result = read => result.map(|observation| MethodResult::AgentObserve { observation }).map_err(client_error),
                }
            }
        }
        Method::AgentAnswer {
            agent_id,
            activation_id,
            ..
        } => authority
            .agent_answer(&agent_id, &activation_id)
            .await
            .map(|receipt| MethodResult::AgentAnswer { receipt })
            .map_err(client_error),
        Method::AgentStatus { agent_id, .. } => {
            tokio::task::spawn_blocking(move || authority.agent_status(&agent_id))
                .await
                .map_err(|_| domain(ErrorData::OperationFailed))?
                .map(|page| MethodResult::DomainPage { page })
                .map_err(client_error)
        }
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
                    rustx_transcript::message::types::UserContentBlock::UploadedFile(file) => {
                        Some(file)
                    }
                    _ => None,
                })
                .collect();
            authority
                .agent_send_message(&agent_id, message, references)
                .await
                .map(|value| MethodResult::AgentMessage {
                    agent_id: value.agent_id,
                    activation_id: value.activation_id,
                    resumed: value.resumed,
                })
                .map_err(client_error)
        }
        Method::AgentInterrupt { agent_id, .. } => authority
            .agent_interrupt_intent(&agent_id)
            .map(|activation_id| MethodResult::AgentInterruptionAccepted {
                agent_id,
                activation_id,
            })
            .map_err(client_error),
        Method::AgentStatistics { agent_id, .. } => authority
            .agent_statistics(&agent_id)
            .await
            .map(|metrics| MethodResult::AgentStatistics { metrics })
            .map_err(client_error),
        Method::AgentTrace {
            agent_id,
            before,
            limit,
            records,
            ..
        } => authority
            .agent_trace(&agent_id, before, limit, records)
            .await
            .map(|value| MethodResult::Trace {
                page: value.page,
                refreshed: value.refreshed,
            })
            .map_err(client_error),
        Method::AgentTraceDetail {
            agent_id,
            record_id,
            ..
        } => authority
            .agent_trace_detail(&agent_id, record_id)
            .await
            .map(|page| MethodResult::DomainPage { page })
            .map_err(client_error),
        Method::AgentTraceLocateTool {
            agent_id, locator, ..
        } => authority
            .agent_trace_locate_tool(&agent_id, locator)
            .await
            .map(|location| MethodResult::TraceToolLocation { location })
            .map_err(client_error),
        Method::AgentTranscript {
            agent_id,
            at,
            limit,
            ..
        } => match authority.agent_transcript_window(&agent_id, &at, limit) {
            Err(ViewError::RuntimeFailure { .. }) => {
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
            Err(ViewError::RuntimeFailure { .. }) => {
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
        } => authority
            .interaction_value_read_async(&interaction, &path, (offset, max_bytes))
            .await
            .map(|value| MethodResult::InteractionValueChunk {
                interaction: value.interaction,
                path: value.path,
                offset: value.offset,
                bytes_base64: value.bytes_base64,
                readable_end: value.readable_end,
                next_offset: value.next_offset,
            })
            .map_err(client_error),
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
                authority.attachment_checkpoint(route.attachment.attachment_id(), &trace_records)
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
        Method::InboundEdit {
            edit_id,
            expected,
            text,
            ..
        } => Ok(MethodResult::InboundMutation {
            outcome: route
                .attachment
                .edit_queued_input(&edit_id, &expected, &text)
                .await
                .map_err(client_error)?,
        }),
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
        Method::TurnCancel { turn_id, .. } => route
            .attachment
            .with_control_authority(|owner| owner.interrupt_turn(&turn_id))
            .map(|attempt_id| MethodResult::CancellationAccepted { attempt_id })
            .map_err(client_error),
        _ => Err(domain(ErrorData::OperationFailed)),
    }
}

async fn read_domain(
    authority: Arc<crate::session_view::host::ClientInner>,
    collection: String,
) -> Result<MethodResult, RpcError> {
    tokio::task::spawn_blocking(move || authority.domain_page(&collection, 0, 32))
        .await
        .map_err(|_| {
            domain(ErrorData::ObservationUnavailable {
                diagnostic: "domain materialization interrupted".into(),
            })
        })?
        .map(|page| MethodResult::DomainPage { page })
        .map_err(client_error)
}

async fn resolve_runtime_run_snapshot(
    authority: &Arc<crate::session_view::host::ClientInner>,
    workflow_documents: &Arc<crate::app_server::workflow_documents::WorkflowDocuments>,
    agent_id: Option<crate::runtime::identity::AgentId>,
    cut: Option<crate::observation::cut::ViewSources>,
    run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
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
        let error = super::client_error(
            crate::session_view::types::ViewError::JobPublicationAbandoned {
                job_id: job_id.clone(),
            },
        );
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
        use crate::session_view::types::ViewError;
        let job_id = crate::runtime::identity::JobId::FIRST;
        let unknown = super::client_error(ViewError::UnknownJob { job_id });
        assert_eq!(
            unknown.data,
            Some(super::ErrorData::UnknownJob {
                job_id: "1000".into()
            })
        );
        let abandoned =
            super::client_error(ViewError::SupervisedJobPublicationAbandoned { job_id });
        assert_eq!(
            abandoned.data,
            Some(super::ErrorData::JobPublicationAbandoned {
                job_id: "1000".into()
            })
        );
        let unconfirmed = super::client_error(ViewError::JobSettlementUnconfirmed {
            job_id,
            message: "containment unconfirmed".into(),
        });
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
            let page = crate::session_view::snapshot::ViewJobPage {
                jobs: Vec::new(),
                matched: 9_007_199_254_740_993,
                returned: 0,
                limit: 64,
                truncated: cursor.is_some(),
                next_cursor: cursor.clone(),
            };
            let result = super::MethodResult::JobPage { page };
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
