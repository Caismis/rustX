#![allow(dead_code)]
use futures_util::{SinkExt, StreamExt};
use rustx::{
    app_server::protocol::*,
    runtime::identity::AttemptId,
    session_view::{ViewAttemptPhase, ViewOutcome, checkpoint::ViewCheckpoint},
};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{Message, client::IntoClientRequest},
};
pub struct Peer {
    socket: WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>,
    callbacks: VecDeque<ServerMessage>,
    notifications: VecDeque<Notification>,
    views: HashMap<(AttachmentTarget, String), Arc<ViewCheckpoint>>,
    next: i64,
}
impl Peer {
    pub async fn connect(endpoint: &str) -> Self {
        let mut request = endpoint.into_client_request().unwrap();
        request
            .headers_mut()
            .insert("Authorization", "Bearer trusted-host-test".parse().unwrap());
        let (socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        let mut peer = Self {
            socket,
            callbacks: VecDeque::new(),
            notifications: VecDeque::new(),
            views: HashMap::new(),
            next: 0,
        };
        peer.rpc(Method::Initialize(InitializeParams {
            protocol_version: APP_SERVER_PROTOCOL_VERSION,
            client: ClientIdentity {
                name: "external-host-handler".into(),
                version: "1".into(),
            },
            presentation: PresentationCapabilities::default(),
        }))
        .await;
        peer
    }
    pub async fn receive(&mut self) -> ServerOutput {
        let Message::Text(text) = self.socket.next().await.unwrap().unwrap() else {
            panic!("JSON-RPC text")
        };
        serde_json::from_str(&text).unwrap()
    }
    pub async fn response(&mut self, call: Method) -> Response {
        let request = serde_json::to_value(Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::Integer(0),
            call,
        })
        .unwrap();
        self.raw_request(request).await
    }

    pub fn next_request_bytes(&self, mut message: serde_json::Value) -> usize {
        message["id"] = serde_json::to_value(RequestId::Integer(self.next + 1)).unwrap();
        message.to_string().len()
    }

    pub async fn raw_request(&mut self, mut message: serde_json::Value) -> Response {
        self.next += 1;
        let id = RequestId::Integer(self.next);
        message["id"] = serde_json::to_value(&id).unwrap();
        self.reply(message).await;
        loop {
            match self.receive().await {
                ServerOutput::Response(response) => {
                    let received = match &response {
                        Response::Success(value) => &value.id,
                        Response::Failure(value) => {
                            value.id.as_ref().expect("correlated RPC failure")
                        }
                    };
                    assert_eq!(received, &id);
                    return response;
                }
                ServerOutput::Callback(callback) => self.callbacks.push_back(callback),
                ServerOutput::Notification(notification) => {
                    self.notifications.push_back(notification);
                }
            }
        }
    }
    pub async fn rpc(&mut self, call: Method) -> MethodResult {
        match self.response(call).await {
            Response::Success(value) => value.result,
            Response::Failure(value) => panic!("RPC failed: {value:?}"),
        }
    }
    pub async fn follow(
        &mut self,
        thread_id: rustx::runtime::identity::ConversationId,
    ) -> AttachmentTarget {
        let MethodResult::Attached { target, .. } =
            self.rpc(Method::SessionAttach { thread_id }).await
        else {
            panic!("resume")
        };
        let MethodResult::Checkpoint { checkpoint } = self
            .rpc(Method::SessionCheckpoint {
                target: target.clone(),
                trace_records: vec![],
            })
            .await
        else {
            panic!("checkpoint")
        };
        let MethodResult::Subscribed {
            registration_id, ..
        } = self
            .rpc(Method::SessionSubscribe {
                target: target.clone(),
                after_cursor: checkpoint.cursor,
            })
            .await
        else {
            panic!("subscribed")
        };
        self.views
            .insert((target.clone(), registration_id), Arc::from(*checkpoint));
        target
    }
    pub async fn callback(&mut self) -> ServerMessage {
        if let Some(callback) = self.callbacks.pop_front() {
            return callback;
        }
        loop {
            match self.receive().await {
                ServerOutput::Callback(callback) => return callback,
                ServerOutput::Notification(notification) => {
                    self.notifications.push_back(notification);
                }
                ServerOutput::Response(_) => panic!("unsolicited response"),
            }
        }
    }
    pub async fn reply(&mut self, value: serde_json::Value) {
        self.socket
            .send(Message::Text(value.to_string().into()))
            .await
            .unwrap();
    }
    pub async fn settled(&mut self, expected: &rustx::runtime::identity::AttemptId) {
        loop {
            let notification = if let Some(notification) = self.notifications.pop_front() {
                notification
            } else {
                match self.receive().await {
                    ServerOutput::Notification(notification) => notification,
                    ServerOutput::Callback(callback) => {
                        self.callbacks.push_back(callback);
                        continue;
                    }
                    ServerOutput::Response(_) => panic!("unsolicited response"),
                }
            };
            match notification.notification {
                NotificationMethod::View {
                    target,
                    registration_id,
                    view,
                } => {
                    self.views
                        .insert((target, registration_id), Arc::clone(&view));
                    if settlement_outcome(&view, expected).is_some() {
                        return;
                    }
                }
                NotificationMethod::ViewDelta {
                    target,
                    registration_id,
                    delta,
                } => {
                    let key = (target, registration_id);
                    let base = self.views.get(&key).unwrap_or_else(|| {
                        panic!("received ViewDelta without base checkpoint for {key:?}")
                    });
                    let view = Arc::new(delta.apply(base).expect("lossless peer ViewDelta"));
                    assert!(view.cursor > base.cursor, "ViewDelta cursor must advance");
                    self.views.insert(key, Arc::clone(&view));
                    if settlement_outcome(&view, expected).is_some() {
                        return;
                    }
                }
                NotificationMethod::ObservationUnavailable { message, .. } => {
                    panic!("settlement source is unavailable: {message}");
                }

                _ => {}
            }
        }
    }
}

pub(crate) fn settlement_outcome<'a>(
    view: &'a ViewCheckpoint,
    expected: &AttemptId,
) -> Option<&'a ViewOutcome> {
    let attempt = view.snapshot.attempt.as_ref()?;
    if attempt.attempt_id.as_ref() == Some(expected)
        && let ViewAttemptPhase::Settled { outcome, .. } = &attempt.phase
    {
        Some(outcome)
    } else {
        None
    }
}
