//! Native first submission and initialization retry linearize at connection
//! admission. The reply waiter never owns durable creation or the submission clock.
use super::{
    AppServerConnection, ErrorData, JsonRpcVersion, Method, MethodResult, Prepared, Reply, Request,
    Response, Success, catalog, domain, failure, host_error,
};
use crate::app_server::{RequestLane, rpc_error::session_error};
impl AppServerConnection {
    pub(super) fn prepare_initialization_retry(
        &self,
        request: &Request,
        association: &super::super::admission::Association,
    ) -> Option<Prepared> {
        let Method::SessionRetryInitialization {
            session_id,
            node_id,
        } = &request.call
        else {
            return None;
        };
        if let Err(error) = self.admitted() {
            return Some(Prepared::ready(Reply::plain(failure(
                Some(request.id.clone()),
                error,
            ))));
        }
        let receipt = crate::local_runtime::composition::SubmissionIntent::now();
        let manager = self.host.manager().clone();
        let session_id = session_id.clone();
        let node_id = node_id.clone();
        let admitted = self.host.admit_request(RequestLane::Control, |owner| {
            let (send, receive) = tokio::sync::oneshot::channel();
            let association = association.clone();
            tokio::spawn(async move {
                let _owner = owner;
                let _association = association;
                let result = manager
                    .retry_failed_initialization(&session_id, node_id.as_ref(), receipt)
                    .await
                    .map_err(super::manager_error);
                let _ = send.send(result);
            });
            receive
        });
        let receiver = match admitted {
            Ok(receiver) => receiver,
            Err(error) => {
                return Some(Prepared::ready(Reply::plain(failure(
                    Some(request.id.clone()),
                    host_error(error),
                ))));
            }
        };
        let id = request.id.clone();
        let association = association.clone();
        Some(Prepared::Pending(Box::pin(async move {
            let result = receiver
                .await
                .unwrap_or_else(|_| Err(domain(ErrorData::OperationFailed)));
            let response = match result {
                Ok(()) => Response::Success(Box::new(Success {
                    jsonrpc: JsonRpcVersion::V2,
                    id,
                    result: MethodResult::SubmissionIntentAccepted {},
                })),
                Err(error) => failure(Some(id), error),
            };
            Some(Reply {
                response,
                publication: None,
                association: Some(association),
                may_have_committed: true,
                registration: None,
            })
        })))
    }

    pub(super) fn prepare_submitted_creation(
        &self,
        request: &Request,
        association: &super::super::admission::Association,
    ) -> Option<Prepared> {
        let Method::SessionCreate {
            settings,
            submission: true,
            input_references,
            dynamic_tools,
        } = &request.call
        else {
            return None;
        };
        let id = &request.id;
        if let Err(error) = self.admitted() {
            return Some(Prepared::ready(Reply::plain(failure(
                Some(id.clone()),
                error,
            ))));
        }
        let receipt = crate::local_runtime::composition::SubmissionIntent::now();
        let manager = self.host.manager().clone();
        let settings = settings.clone();
        let input_references = input_references.clone();
        let dynamic_tools = dynamic_tools.clone();
        let admitted = self.host.admit_request(RequestLane::Metadata, |owner| {
            let sessions = self.sessions.clone();
            let connection = self.clone();
            let (send, receive) = tokio::sync::oneshot::channel();
            let association = association.clone();
            tokio::spawn(async move {
                let _owner = owner;
                let _association = association;
                connection.observe_repair_workspace(&settings.cwd);
                let result = async {
                    let dynamic_tools = connection.resolve_tools(dynamic_tools).await?;
                    drop(connection);
                    let settings = manager
                        .resolve_session_input_references(settings, input_references)
                        .await
                        .map_err(super::super::rpc_error::session_input_error)?;
                    let result = manager
                        .create_session_submitted(settings, dynamic_tools, receipt)
                        .await
                        .map_err(session_error)?;
                    catalog::transition(result, &sessions, &manager).await
                }
                .await;
                let _ = send.send(result);
            });
            receive
        });
        let receiver = match admitted {
            Ok(receiver) => receiver,
            Err(error) => {
                return Some(Prepared::ready(Reply::plain(failure(
                    Some(id.clone()),
                    host_error(error),
                ))));
            }
        };
        let id = id.clone();
        let association = association.clone();
        Some(Prepared::Pending(Box::pin(async move {
            let result = receiver
                .await
                .unwrap_or_else(|_| Err(domain(ErrorData::OperationFailed)));
            let response = match result {
                Ok(result) => Response::Success(Box::new(Success {
                    jsonrpc: JsonRpcVersion::V2,
                    id,
                    result,
                })),
                Err(error) => failure(Some(id), error),
            };
            Some(Reply {
                response,
                publication: None,
                association: Some(association),
                may_have_committed: true,
                registration: None,
            })
        })))
    }
}
