//! Authenticated `ProductRoot` schedules and exact-node Workflow recovery.
use super::AppServerConnection;
use crate::app_server::host::ServerOperation;
use crate::app_server::protocol::{ErrorData, Method, MethodResult, RpcError};
use crate::app_server::rpc_error::{domain, manager_error};

// Bound both the number of native records fetched and the serialized response.
// A catalog cursor always resumes at the first omitted definition.
const MAX_SCHEDULES: u32 = 100;

fn page_limit(limit: u32) -> Result<u32, RpcError> {
    if limit == 0 {
        return Err(domain(ErrorData::InvalidParams));
    }
    Ok(limit.min(MAX_SCHEDULES))
}

fn bound_schedules(
    entries: &mut Vec<crate::scheduler::ScheduleValue>,
    offset: u64,
    limit: u32,
) -> Result<Option<u64>, RpcError> {
    let mut remaining = crate::observation::bounded::CHECKPOINT_TARGET_BYTES;
    for (index, entry) in entries.iter().enumerate() {
        if index < limit as usize
            && let Some(bytes) = crate::observation::bounded::bounded_structural_len_with_budget(
                entry,
                remaining.saturating_sub(1),
                None,
            )
        {
            remaining -= bytes + 1;
            continue;
        }
        if index == 0 {
            return Err(domain(ErrorData::CatalogItemTooLarge));
        }
        entries.truncate(index);
        return Ok(Some(offset.saturating_add(index as u64)));
    }
    Ok(None)
}

impl AppServerConnection {
    #[allow(clippy::too_many_lines)] // Exhaustive routing retains each operation owner through its native result.
    pub(super) async fn schedule(
        &self,
        method: Method,
        request_owner: ServerOperation,
    ) -> Result<MethodResult, RpcError> {
        match method {
            Method::SchedulePromptPage {
                id,
                revision,
                ordinal,
            } => {
                use base64::Engine as _;
                let page = self
                    .host
                    .manager()
                    .schedule_prompt_page(id, revision, ordinal)
                    .await
                    .map_err(manager_error)?;
                Ok(MethodResult::SchedulePromptPage {
                    data_base64: page
                        .map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes)),
                })
            }
            Method::ScheduleCatalog {
                session_id,
                after,
                limit,
                query,
            } => {
                let limit = page_limit(limit)?;
                let mut page = self
                    .host
                    .manager()
                    .schedule_catalog(session_id.as_ref(), after.as_ref(), limit, query.as_deref())
                    .await
                    .map_err(manager_error)?;
                let offset = after.map_or(0, |cursor| cursor.offset);
                if let Some(offset) = bound_schedules(&mut page.entries, offset, limit)? {
                    page.next = Some(
                        crate::local_runtime::session_runtime_manager::ScheduleCatalogCursor {
                            offset,
                        },
                    );
                }
                Ok(MethodResult::ScheduleCatalog { page })
            }
            Method::WorkflowScheduledRecovery {
                session_id,
                node_id,
                start_id,
                after_effect_ordinal,
                limit,
            } => {
                let recovery = self
                    .host
                    .manager()
                    .scheduled_workflow_recovery(
                        &session_id,
                        &node_id,
                        start_id,
                        after_effect_ordinal,
                        limit,
                    )
                    .await
                    .map_err(manager_error)?;
                Ok(MethodResult::ScheduledWorkflowRecovery { recovery })
            }

            Method::ScheduleList {
                session_id,
                node_id,
                offset,
                limit,
            } => {
                let limit = page_limit(limit)?;
                let mut schedules = self
                    .host
                    .manager()
                    .schedule_list(&session_id, &node_id, offset, limit + 1)
                    .await
                    .map_err(manager_error)?;
                let next_offset = bound_schedules(&mut schedules, offset, limit)?;
                Ok(MethodResult::Schedules {
                    schedules,
                    next_offset,
                })
            }
            Method::ScheduleGet {
                session_id,
                node_id,
                id,
            } => {
                let schedule = self
                    .host
                    .manager()
                    .schedule_get(&session_id, &node_id, id)
                    .await
                    .map_err(manager_error)?;
                Ok(MethodResult::Schedule { schedule })
            }
            method @ (Method::ScheduleCommand { .. }
            | Method::WorkflowScheduledCancel { .. }
            | Method::WorkflowScheduledReconcile { .. }) => {
                let manager = self.host.manager().clone();
                let (sender, receiver) = tokio::sync::oneshot::channel();
                // Retain host admission through native settlement even if this
                // connection or its response waiter disappears after acceptance.
                tokio::spawn(async move {
                    let _request = request_owner;
                    let result = match method {
                        Method::WorkflowScheduledCancel {
                            session_id,
                            node_id,
                            start_id,
                        } => manager
                            .cancel_scheduled_workflow(&session_id, &node_id, start_id)
                            .await
                            .map(|recovery| MethodResult::ScheduledWorkflowRecovery { recovery })
                            .map_err(manager_error),
                        Method::WorkflowScheduledReconcile {
                            session_id,
                            node_id,
                            start_id,
                            after_effect_ordinal,
                            limit,
                        } => manager
                            .reconcile_scheduled_workflow(
                                &session_id,
                                &node_id,
                                start_id,
                                after_effect_ordinal,
                                limit,
                            )
                            .await
                            .map(|recovery| MethodResult::ScheduledWorkflowRecovery { recovery })
                            .map_err(manager_error),

                        Method::ScheduleCommand {
                            session_id,
                            node_id,
                            command,
                        } => manager
                            .schedule_command(&session_id, &node_id, command)
                            .await
                            .map(|result| MethodResult::ScheduleCommand { result })
                            .map_err(manager_error),
                        _ => unreachable!("closed Scheduler mutation family"),
                    };
                    let _ = sender.send(result);
                });
                receiver
                    .await
                    .map_err(|_| domain(ErrorData::OperationFailed))?
            }
            _ => unreachable!("Scheduler request family"),
        }
    }
}
