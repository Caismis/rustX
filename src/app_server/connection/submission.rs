use super::{
    AppServerConnection, ErrorData, JsonRpcVersion, Method, MethodResult, Prepared, Reply, Request,
    Response, Success, domain, failure, host_error,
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
                    result: MethodResult::InitializationRetryAccepted {},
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

use crate::app_server::protocol::{RpcError, SessionInputTarget};
use crate::app_server::rpc_error::manager_error;
use crate::local_runtime::session_controller::SessionController;

pub(super) async fn lookup(
    sessions: &SessionController,
    target: SessionInputTarget,
    input_id: String,
) -> Result<MethodResult, RpcError> {
    use rustx_session::Session;
    let correlation = rustx_session::inbox::input_correlation(&input_id)
        .ok_or_else(|| domain(ErrorData::InvalidParams))?;
    let access = sessions
        .acquire_read(&target.session_id, Some(&target.node_id))
        .await
        .map_err(session_error)?;
    if access.conversation_id != target.conversation_id {
        return Err(domain(ErrorData::StaleAttachment));
    }
    tokio::task::spawn_blocking(move || {
        let store = Session::open_existing(access.conversation_id, &access.database_path)?
            .with_lifecycle(access.allocation);
        let (acceptance, gate) = store.lookup_submission(&correlation)?;
        Ok::<_, rustx_session::StoreError>(MethodResult::InboundSubmission { acceptance, gate })
    })
    .await
    .map_err(|_| domain(ErrorData::OperationFailed))?
    .map_err(|_| domain(ErrorData::OperationFailed))
}

pub(super) async fn submit(
    manager: crate::local_runtime::session_runtime_manager::SessionRuntimeManager,
    method: Method,
) -> Result<MethodResult, RpcError> {
    use crate::local_runtime::session_runtime_manager::submission::SubmissionError;
    use crate::session_view::host::{InputMode, InputReceipt};
    let (target, content, input_id, mode) = match method {
        Method::TurnStart {
            target,
            content,
            input_id,
        } => (target, content, input_id, InputMode::Start),
        Method::TurnSteer {
            target,
            content,
            expected_turn_id,
            input_id,
        } => (
            target,
            content,
            input_id,
            InputMode::Steer(expected_turn_id),
        ),
        Method::InboundQueue {
            target,
            content,
            input_id,
        } => (target, content, input_id, InputMode::Queue),
        _ => unreachable!("input methods"),
    };
    match manager.submit_input(target, content, input_id, mode).await {
        Ok(InputReceipt::Queued(accepted)) => Ok(MethodResult::InboundAccepted {
            message_id: accepted.message_id,
            inbound_sequence: accepted.inbound_sequence,
        }),
        Ok(InputReceipt::Turn {
            accepted,
            turn_id,
            started,
        }) => Ok(MethodResult::TurnInputAccepted {
            turn_id,
            disposition: if started {
                crate::app_server::protocol::TurnInputDisposition::Started
            } else {
                crate::app_server::protocol::TurnInputDisposition::Steered
            },
            message_id: accepted.message_id,
            inbound_sequence: accepted.inbound_sequence,
        }),
        Err(error) => Err(match error {
            SubmissionError::InvalidInputId => domain(ErrorData::InvalidParams),
            SubmissionError::StaleSelection => domain(ErrorData::StaleAttachment),
            SubmissionError::Session(error) => session_error(error),
            SubmissionError::Runtime(error) => manager_error(error),
        }),
    }
}
