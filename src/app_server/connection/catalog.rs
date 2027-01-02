use super::{AppServerConnection, release_route};
use crate::app_server::host::ServerOperation;
use crate::app_server::protocol::{ErrorData, Method, MethodResult, RpcError};
use crate::app_server::rpc_error::{domain, manager_error, rpc_error, session_error};
use crate::local_runtime::session::{ForkPoint, ForkSource};
use crate::local_runtime::session_controller::SessionController;
use crate::local_runtime::session_runtime_manager::RuntimeManagerError;
use crate::local_runtime::session_runtime_manager::status::StatusRead;
use crate::session_view::history_observation::HistoryAccess;

impl AppServerConnection {
    #[allow(clippy::too_many_lines)]
    pub(super) async fn catalog(
        &self,
        method: Method,
        request_owner: ServerOperation,
    ) -> Result<MethodResult, RpcError> {
        let fleet_error =
            |message: String| rpc_error(-32000, &message, Some(ErrorData::OperationFailed));
        match method {
            Method::InboundSubmissionLookup { target, input_id } => {
                super::submission::lookup(&self.sessions, target, input_id).await
            }
            method @ (Method::TurnStart { .. }
            | Method::TurnSteer { .. }
            | Method::InboundQueue { .. }) => {
                let manager = self.host.manager().clone();
                tokio::spawn(async move {
                    let _request = request_owner;
                    super::submission::submit(manager, method).await
                })
                .await
                .map_err(|_| domain(ErrorData::OutcomeUnknown))?
            }
            Method::ThreadToolsStage {
                previous,
                count,
                definitions,
            } => self.stage_tools(previous.as_ref(), count, &definitions),
            Method::ThreadToolsAbort { catalog } => self.abort_tools(&catalog),
            Method::ThreadToolsProvide {
                thread_id,
                runtime_incarnation,
                enabled,
            } => {
                let callbacks = self.host.callbacks();
                if enabled {
                    let lifecycle = self
                        .host
                        .manager()
                        .provider_lifecycle(&thread_id, runtime_incarnation)
                        .ok_or_else(|| domain(ErrorData::StaleAttachment))?;
                    callbacks
                        .follow(
                            &self.callbacks.id,
                            &thread_id,
                            lifecycle,
                            Some(runtime_incarnation),
                        )
                        .map_err(domain)?;
                } else {
                    callbacks.unfollow(&self.callbacks.id, &thread_id, Some(runtime_incarnation));
                }
                Ok(MethodResult::ThreadToolsProvided {})
            }
            Method::ThreadToolsRead {
                thread_id,
                catalog,
                offset,
            } => {
                let thread = self
                    .sessions
                    .thread(&thread_id)
                    .await
                    .map_err(session_error)?;
                super::hosted::page(thread.dynamic_tools, catalog, offset)
            }
            Method::ThreadRead { thread_id } => {
                let metadata = self
                    .sessions
                    .thread(&thread_id)
                    .await
                    .map_err(session_error)?;
                Ok(MethodResult::Thread {
                    thread: crate::app_server::thread_status::Thread::project(
                        metadata,
                        self.host.manager(),
                        StatusRead::Immediate,
                    )
                    .await?,
                })
            }
            Method::ThreadStatusRead { thread_ids } => {
                if !(1..=64).contains(&thread_ids.len()) {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let statuses = self
                    .host
                    .manager()
                    .thread_status_proofs(thread_ids)
                    .await
                    .map_err(manager_error)?;
                Ok(MethodResult::ThreadStatuses {
                    data: statuses
                        .into_iter()
                        .map(|entry| entry.map(Into::into))
                        .collect(),
                })
            }
            Method::ThreadLoadedList { offset, limit } => {
                let (data, next_offset) = self
                    .host
                    .manager()
                    .loaded_thread_statuses(offset, limit)
                    .await
                    .map_err(manager_error)?;
                Ok(MethodResult::LoadedThreads {
                    data: data.into_iter().map(Into::into).collect(),
                    next_offset,
                })
            }
            Method::ThreadList {
                offset,
                limit,
                archived,
            } => {
                let (metadata, next_offset) = self
                    .sessions
                    .threads(offset, limit, archived)
                    .await
                    .map_err(session_error)?;
                let data = crate::app_server::thread_status::ThreadSummary::project(
                    metadata,
                    self.host.manager(),
                )
                .await?;
                Ok(MethodResult::Threads { data, next_offset })
            }
            Method::ThreadName { thread_id, name } => {
                let metadata = self
                    .sessions
                    .update_thread(
                        &thread_id,
                        crate::local_runtime::session::threads::ThreadUpdate::Name(name),
                    )
                    .await
                    .map_err(session_error)?;
                Ok(MethodResult::Thread {
                    thread: crate::app_server::thread_status::Thread::project(
                        metadata,
                        self.host.manager(),
                        StatusRead::AfterCommit,
                    )
                    .await
                    .map_err(|_| domain(ErrorData::OutcomeUnknown))?,
                })
            }
            method @ (Method::ThreadArchive { .. } | Method::ThreadUnarchive { .. }) => {
                let (thread_id, archived) = match method {
                    Method::ThreadArchive { thread_id } => (thread_id, true),
                    Method::ThreadUnarchive { thread_id } => (thread_id, false),
                    _ => unreachable!("archive methods"),
                };
                let manager = self.host.manager().clone();
                let (sender, receiver) = tokio::sync::oneshot::channel();
                tokio::spawn(async move {
                    let _request = request_owner;
                    let result = async {
                        let metadata = manager
                            .archive_thread(thread_id, archived)
                            .await
                            .map_err(manager_error)?;
                        Ok(MethodResult::Thread {
                            thread: crate::app_server::thread_status::Thread::project(
                                metadata,
                                &manager,
                                StatusRead::AfterCommit,
                            )
                            .await
                            .map_err(|_| domain(ErrorData::OutcomeUnknown))?,
                        })
                    }
                    .await;
                    let _ = sender.send(result);
                });
                receiver
                    .await
                    .map_err(|_| domain(ErrorData::OperationFailed))?
            }
            Method::SessionDelete {
                session_id,
                expected_target_revision,
            } => {
                let manager = self.host.manager().clone();
                let (sender, receiver) = tokio::sync::oneshot::channel();
                tokio::spawn(async move {
                    let _request = request_owner;
                    let result = manager
                        .delete_session(&session_id, &expected_target_revision)
                        .await
                        .map(deletion)
                        .map_err(manager_error);
                    let _ = sender.send(result);
                });
                receiver
                    .await
                    .map_err(|_| domain(ErrorData::OperationFailed))?
            }
            Method::SessionBranchReceipt {
                session_id,
                correlation,
            } => Ok(
                match self
                    .sessions
                    .branch_receipt(&session_id, &correlation)
                    .await
                    .map_err(session_error)?
                {
                    Some((session, message_id, inbound_sequence)) => MethodResult::BranchAccepted {
                        session,
                        message_id,
                        inbound_sequence,
                    },
                    None => MethodResult::BranchReceiptMissing {},
                },
            ),
            Method::SessionSubmitBranch {
                target,
                ownership_generation,
                surface_revision,
                boundary,
                correlation,
                replacement,
            } => {
                if correlation.trim().is_empty() || correlation.len() > 256 {
                    return Err(domain(ErrorData::InvalidParams));
                }
                let manager = self.host.manager().clone();
                let sessions = manager.session_controller();
                let host = self.host.clone();
                let routes = self.routes.clone();
                let changed = self.changed.clone();
                // The server owns both publication and activation after dispatch.
                tokio::spawn(async move {
                    let _request = request_owner;
                    let session_id = target.session_id;
                    let node_id = target.node_id;
                    let source = sessions
                        .check_branch_source(&session_id, &node_id, &ownership_generation)
                        .await
                        .map_err(session_error)?;
                    if source != target.conversation_id {
                        return Err(domain(ErrorData::InvalidParams));
                    }
                    // Internal execution admission supplies configured hooks even for
                    // cold history. No client attachment is created or required.
                    let runtime = manager
                        .load(&session_id, Some(&node_id))
                        .await
                        .map_err(manager_error)?;
                    let conversation = runtime.conversation_id();
                    let incarnation = runtime.incarnation_id();
                    let (switch, hooks) = manager
                        .begin_switch(&session_id, Some((conversation, incarnation)))
                        .await
                        .map_err(manager_error)?;
                    let (result, accepted) = sessions
                        .submit_branch(
                            &session_id,
                            &node_id,
                            ownership_generation,
                            surface_revision,
                            &boundary,
                            correlation,
                            replacement,
                            hooks,
                        )
                        .await
                        .map_err(session_error)?;
                    let session = result.session;
                    let unloaded = manager.unload_incarnation(conversation, incarnation).await;
                    let route = routes
                        .lock()
                        .expect("routes mutex")
                        .active
                        .get(&session_id)
                        .cloned();
                    if let Some(route) = route.filter(|route| {
                        route.target.runtime_incarnation == incarnation
                            && &route.target.conversation_id == conversation
                    }) {
                        release_route(&host, &routes, &route);
                    }
                    changed.notify_one();
                    drop(switch);
                    unloaded.map_err(|_| domain(ErrorData::OutcomeUnknown))?;
                    // Runtime activation admits its recovered pending batch once.
                    manager
                        .register_submission(
                            &session.id,
                            &session.active_node,
                            crate::local_runtime::composition::SubmissionIntent::now(),
                        )
                        .await
                        .map_err(|_| domain(ErrorData::OutcomeUnknown))?;
                    if result.durability_diagnostic.is_some() {
                        return Err(domain(ErrorData::OutcomeUnknown));
                    }
                    Ok(MethodResult::BranchAccepted {
                        session,
                        message_id: accepted.message_id,
                        inbound_sequence: accepted.sequence,
                    })
                })
                .await
                .map_err(|_| domain(ErrorData::OutcomeUnknown))?
            }
            Method::SessionSwitchNode { target, node_id } => {
                let route = self.route(&target)?;
                let manager = self.host.manager().clone();
                // Before unload, an explicit refusal leaves this exact route live.
                let refuse = |error| match error {
                    RuntimeManagerError::TransitionFailed(message) => {
                        rpc_error(-32000, &message, Some(ErrorData::InvalidState))
                    }
                    other => manager_error(other),
                };
                let (switch, _) = manager
                    .begin_switch(
                        &target.session_id,
                        Some((&target.conversation_id, target.runtime_incarnation)),
                    )
                    .await
                    .map_err(refuse)?;
                let host = self.host.clone();
                let routes = self.routes.clone();
                let changed = self.changed.clone();
                let (sender, receiver) = tokio::sync::oneshot::channel();
                tokio::spawn(async move {
                    let _request = request_owner;
                    let result = async {
                        let _switch = switch;
                        manager
                            .unload_incarnation(&target.conversation_id, target.runtime_incarnation)
                            .await
                            .map_err(manager_error)?;
                        let session = manager
                            .session_controller()
                            .set_current_node(&target.session_id, &node_id)
                            .await
                            .map_err(session_error)?;
                        Ok(MethodResult::Session {
                            session,
                            idle_history_generation: None,
                        })
                    }
                    .await;
                    release_route(&host, &routes, &route);
                    changed.notify_one();
                    let _ = sender.send(result);
                });
                receiver
                    .await
                    .map_err(|_| domain(ErrorData::OperationFailed))?
            }
            Method::SessionExportPrepare { session_id } => {
                let download =
                    crate::app_server::archive_download::prepare(&self.host, session_id.clone())
                        .await
                        .map_err(|reason| {
                            let data = match reason {
                            crate::session_archive::SessionArchivePrepareError::UnknownSession => {
                                ErrorData::UnknownSession { session_id }
                            }
                            crate::session_archive::SessionArchivePrepareError::Busy => {
                                ErrorData::RequestCapacity
                            }
                            reason => ErrorData::ArchivePreparationFailed { reason },
                        };
                            rpc_error(-32000, &reason.to_string(), Some(data))
                        })?;
                Ok(MethodResult::SessionArchive { download })
            }
            Method::FleetReceipt { command } => {
                let outcome = self
                    .host
                    .manager()
                    .fleet_receipt(&command)
                    .await
                    .map_err(fleet_error)?;
                Ok(MethodResult::FleetReceipt { outcome })
            }
            Method::FleetResources { after } => {
                let page = self
                    .host
                    .manager()
                    .resource_page(after)
                    .await
                    .map_err(manager_error)?;
                Ok(MethodResult::FleetResources { page })
            }
            Method::FleetCleanupSession {
                session_id,
                expected_target_revision,
            } => {
                let manager = self.host.manager().clone();
                tokio::spawn(async move {
                    let _request = request_owner;
                    manager
                        .cleanup_session(session_id, expected_target_revision)
                        .await
                        .map(deletion)
                        .map_err(manager_error)
                })
                .await
                .map_err(|_| domain(ErrorData::OperationFailed))?
            }
            Method::PeerStatus {
                session_id,
                addresses,
            } => {
                let status = self
                    .host
                    .manager()
                    .fleet_manager()
                    .peer_status(&session_id, addresses)
                    .await
                    .map_err(fleet_error)?;
                Ok(MethodResult::PeerStatus { status })
            }
            Method::PeerSetInbox {
                session_id,
                address,
                replies_only,
            } => {
                let status = self
                    .host
                    .manager()
                    .fleet_manager()
                    .set_inbox(&session_id, &address, replies_only)
                    .await
                    .map_err(fleet_error)?;
                Ok(MethodResult::PeerInbox { status })
            }
            Method::PeerReply {
                session_id,
                address,
                target_address,
                message,
                request_id,
            } => {
                use crate::local_runtime::session_runtime_manager::PeerSendError;
                let receipt = self
                    .host
                    .manager()
                    .fleet_manager()
                    .peer_reply(&session_id, address, target_address, message, request_id)
                    .await
                    .map_err(|error| match error {
                        PeerSendError::Rejected(message) => fleet_error(message),
                        PeerSendError::Uncertain => domain(ErrorData::PeerUncertain),
                    })?;
                Ok(MethodResult::PeerReply { receipt })
            }
            Method::FleetList { after } => {
                let fleets = self
                    .host
                    .manager()
                    .fleet_list()
                    .await
                    .map_err(fleet_error)?;
                let (fleets, next) =
                    crate::local_runtime::fleet::roster::page(fleets, after.as_deref())
                        .map_err(fleet_error)?;
                Ok(MethodResult::Fleets { fleets, next })
            }
            Method::FleetBoard { fleet_id, before } => {
                let page = self
                    .host
                    .manager()
                    .fleet_board(&fleet_id, before.as_deref())
                    .await
                    .map_err(fleet_error)?;
                Ok(MethodResult::FleetBoard { page })
            }
            Method::FleetTask { fleet_id, request } => {
                let result = self
                    .host
                    .manager()
                    .fleet_task(&fleet_id, request)
                    .await
                    .map_err(|error| match error {
                        crate::local_runtime::fleet::TaskError::Rejected(message) => {
                            rpc_error(-32000, &message, Some(ErrorData::FleetTaskRejected))
                        }
                        crate::local_runtime::fleet::TaskError::Unconfirmed(message) => {
                            fleet_error(message)
                        }
                    })?;
                Ok(MethodResult::FleetTask { result })
            }
            Method::FleetCard { fleet_id, request } => {
                let result = self
                    .host
                    .manager()
                    .fleet_card(&fleet_id, request)
                    .await
                    .map_err(fleet_error)?;
                Ok(MethodResult::FleetCard { result })
            }
            Method::FleetCommand { command } => {
                let outcome = self
                    .host
                    .manager()
                    .fleet_command(command)
                    .await
                    .map_err(fleet_error)?;
                Ok(MethodResult::FleetCommand { outcome })
            }
            Method::SessionSearchMessages(params) => {
                self.host.manager().ensure_search_worker();
                let index = self.sessions.search_index();
                tokio::task::spawn_blocking(move || super::search::search(&index, params))
                    .await
                    .map_err(|_| domain(ErrorData::OperationFailed))?
                    .map(MethodResult::SessionSearchMessages)
            }
            Method::SessionList {
                query,
                offset,
                limit,
            } => {
                let page = self
                    .sessions
                    .list_sessions(query.as_deref(), offset, limit)
                    .await
                    .map_err(session_error)?;
                Ok(MethodResult::Sessions {
                    sessions: crate::app_server::thread_status::SessionSummary::project(
                        page.sessions,
                        self.host.manager(),
                        &self.sessions,
                    )
                    .await?,
                    next_offset: page.next_offset,
                })
            }
            Method::SessionSummary { session_id } => {
                let metadata = self
                    .sessions
                    .read_session_summary(&session_id)
                    .await
                    .map_err(session_error)?;
                let summary = crate::app_server::thread_status::SessionSummary::project(
                    vec![metadata],
                    self.host.manager(),
                    &self.sessions,
                )
                .await?
                .pop()
                .expect("one Session summary");
                Ok(MethodResult::SessionSummary { summary })
            }
            Method::SessionRead { session_id, browse } => {
                let (session, generation) = self
                    .sessions
                    .catalog
                    .lock()
                    .await
                    .history_target(&session_id)
                    .map_err(session_error)?;
                let idle_history = browse
                    && match self
                        .host
                        .manager()
                        .history_access(session.active_conversation_id.clone())
                        .await
                    {
                        HistoryAccess::Attach => false,
                        HistoryAccess::Browse => true,
                        HistoryAccess::InspectStore => self
                            .sessions
                            .read_history(
                                Some(self.host.manager()),
                                self.history_reader.clone(),
                                &session_id,
                                &session.active_node,
                                rustx_session::SessionReader::has_idle_history,
                            )
                            .await
                            .is_ok_and(|(id, idle)| idle && id == session.active_conversation_id),
                    };
                Ok(MethodResult::Session {
                    session,
                    idle_history_generation: idle_history.then(|| generation.to_string()),
                })
            }
            Method::SessionCreate {
                mut settings,
                input_references,
                dynamic_tools,
                ..
            } => {
                let manager = self.host.manager();
                if self.session_workspace.as_ref() == Some(&settings.cwd) {
                    settings.cwd = manager
                        .register_workspace(
                            settings.cwd,
                            None,
                            tokio_util::sync::CancellationToken::new(),
                        )
                        .await
                        .map_err(|error| {
                            rpc_error(-32602, &error.to_string(), Some(ErrorData::InvalidParams))
                        })?
                        .path;
                }
                let settings = self.initial_settings(settings, input_references).await?;
                let dynamic_tools = self.resolve_tools(dynamic_tools).await?;
                let result = manager
                    .create_thread(settings, dynamic_tools)
                    .await
                    .map_err(session_error)?;
                transition(result, &self.sessions, self.host.manager()).await
            }
            Method::SessionName { session_id, name } => Ok(MethodResult::Session {
                idle_history_generation: None,
                session: self
                    .sessions
                    .rename_session(&session_id, &name)
                    .await
                    .map_err(session_error)?,
            }),
            Method::SessionNode {
                session_id,
                node_id,
            } => Ok(MethodResult::Node {
                node: self
                    .sessions
                    .observe_node(&session_id, &node_id)
                    .await
                    .map_err(session_error)?,
            }),
            Method::SessionNodeValueRead {
                reference,
                offset,
                max_bytes,
            } => Ok(MethodResult::NodeValueChunk {
                chunk: self
                    .sessions
                    .node_value_read(&reference, offset, max_bytes)
                    .await
                    .map_err(session_error)?,
            }),
            Method::SessionTree {
                session_id,
                offset,
                limit,
            } => {
                let (nodes, next_offset) = self
                    .sessions
                    .observe_tree(&session_id, offset, limit)
                    .await
                    .map_err(session_error)?;
                Ok(MethodResult::Tree { nodes, next_offset })
            }
            Method::SessionForkReceipt {
                correlation,
                session_id,
            } => {
                match self
                    .sessions
                    .fork_receipt(operation_id(&correlation)?, &session_id)
                    .await
                    .map_err(session_error)?
                {
                    Some(result) => transition(result, &self.sessions, self.host.manager()).await,
                    None => Ok(MethodResult::ForkReceiptMissing {}),
                }
            }
            Method::SessionForkProjection {
                correlation,
                session_id,
                node_id,
                ledger,
                activation,
            } => {
                let result = self
                    .sessions
                    .fork(
                        operation_id(&correlation)?,
                        ForkSource {
                            session_id,
                            node_id,
                            point: ForkPoint::Projection { ledger, activation },
                        },
                    )
                    .await
                    .map_err(session_error)?;
                transition(result, &self.sessions, self.host.manager()).await
            }
            Method::SessionFork {
                numbered_title,
                correlation,
                session_id,
                node_id,
                surface_revision,
                boundary,
                side,
            } => {
                let result = self
                    .sessions
                    .fork(
                        operation_id(&correlation)?,
                        ForkSource {
                            session_id,
                            node_id,
                            point: ForkPoint::Message {
                                numbered_title,
                                revision: surface_revision,
                                boundary,
                                side,
                            },
                        },
                    )
                    .await
                    .map_err(session_error)?;
                transition(result, &self.sessions, self.host.manager()).await
            }
            Method::SessionBranch {
                session_id,
                node_id,
                surface_revision,
                boundary,
                side,
            } => {
                let (switch, _) = self
                    .host
                    .manager()
                    .begin_switch(&session_id, None)
                    .await
                    .map_err(manager_error)?;
                let result = self
                    .sessions
                    .branch_at(&session_id, &node_id, surface_revision, &boundary, side)
                    .await
                    .map_err(session_error)?;
                drop(switch);
                transition(result, &self.sessions, self.host.manager()).await
            }
            Method::SessionDeletePreview { session_id } => {
                Ok(deletion(self.sessions.delete_preview(&session_id).await))
            }
            Method::SessionRecoverDeletion { session_id } => {
                let manager = self.host.manager().clone();
                let (sender, receiver) = tokio::sync::oneshot::channel();
                tokio::spawn(async move {
                    let _request = request_owner;
                    let result = manager
                        .recover_session_deletion(&session_id)
                        .await
                        .map(deletion)
                        .map_err(manager_error);
                    let _ = sender.send(result);
                });
                receiver
                    .await
                    .map_err(|_| domain(ErrorData::OperationFailed))?
            }
            _ => Err(domain(ErrorData::OperationFailed)),
        }
    }
}

pub(super) async fn transition(
    result: crate::local_runtime::session_controller::SessionTransitionResult,
    sessions: &SessionController,
    manager: &crate::local_runtime::session_runtime_manager::SessionRuntimeManager,
) -> Result<MethodResult, RpcError> {
    let node = sessions
        .observe_node(&result.session.id, &result.session.active_node)
        .await
        .map_err(|_| domain(ErrorData::OutcomeUnknown))?;
    let editor = crate::app_server::editor_read::locator(result.session.id.clone(), &node);
    Ok(MethodResult::SessionTransition {
        thread: crate::app_server::thread_status::Thread::project(
            sessions
                .thread(&result.session.active_conversation_id)
                .await
                .map_err(|_| domain(ErrorData::OutcomeUnknown))?,
            manager,
            StatusRead::AfterCommit,
        )
        .await
        .map_err(|_| domain(ErrorData::OutcomeUnknown))?,
        session: result.session,
        editor,
        durability_diagnostic: result
            .durability_diagnostic
            .map(|_| "Committed; durable barrier not confirmed".into()),
    })
}
fn deletion(result: crate::local_runtime::session::deletion::SessionDeleteResult) -> MethodResult {
    MethodResult::Deletion {
        result: crate::app_server::session_deletion::project(result),
    }
}

fn operation_id(value: &str) -> Result<uuid::Uuid, RpcError> {
    uuid::Uuid::parse_str(value)
        .ok()
        .filter(|id| !id.is_nil())
        .ok_or_else(|| domain(ErrorData::InvalidParams))
}
