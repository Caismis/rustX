//! A real `rustx app-server --listen stdio` parent owning one Session.
//!
//! The parent is the product process: its Session is created by the durable
//! Session owner before launch (as a client would through `thread/start`),
//! every control and read goes through the App Server protocol, and shutdown
//! is the owner's explicit SIGTERM drain — never an inferred meaning of EOF.
//!
//! Readiness is the protocol itself: a request blocks on its correlated
//! response. Wall-clock timeouts are outer liveness guards only.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use rustx::app_server::protocol::{
    AttachmentTarget, ClientIdentity, Failure, InitializeParams, JsonRpcVersion, Method,
    MethodResult, Notification, NotificationMethod, PresentationCapabilities, Request, RequestId,
    Response, UserInputBlock,
};
use rustx::local_runtime::SessionId;
use rustx::session_view::{ViewCursor, ViewSnapshot};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};

const LIVENESS: std::time::Duration = std::time::Duration::from_mins(2);

enum Record {
    Response(Response),
    Notification(Notification),
}

pub(crate) struct Parent {
    pub(crate) child: tokio::process::Child,
    stdin: Option<tokio::process::ChildStdin>,
    stdout: Lines<BufReader<tokio::process::ChildStdout>>,
    next_id: i64,
    pub(crate) session_id: SessionId,
    target: Option<AttachmentTarget>,
    notifications: VecDeque<NotificationMethod>,
    checkpoints: HashMap<(AttachmentTarget, ViewCursor), Arc<rustx::session_view::checkpoint::ViewCheckpoint>>,
    views: HashMap<(AttachmentTarget, String), Arc<rustx::session_view::checkpoint::ViewCheckpoint>>,
}

pub(crate) struct ParentBindings {
    pub(crate) config: PathBuf,
    pub(crate) runtime_root: PathBuf,
    pub(crate) workspace: PathBuf,
    pub(crate) home: PathBuf,
    pub(crate) execution: bool,
    pub(crate) program: PathBuf,
}

impl Parent {
    pub(crate) async fn spawn(
        bindings: &ParentBindings,
        environment: &[(&str, &str)],
        session: Option<&SessionId>,
    ) -> Self {
        let session_id = if let Some(session) = session {
            session.clone()
        } else {
            let controller = rustx::local_runtime::session_controller::SessionController::open(
                &bindings.runtime_root,
            )
            .expect("the durable Session owner opens");
            let session = controller
                .create_session(
                    rustx::local_runtime::session::SessionPersistentState::from_input(
                        &rustx::local_runtime::SessionConfigInput::new(
                            bindings
                                .workspace
                                .canonicalize()
                                .expect("registered Workspace"),
                        ),
                    ),
                )
                .await
                .expect("the parent Session is created")
                .session;
            controller
                .rename_session(&session.id, "Subagent boundary fixture")
                .await
                .expect("the parent fixture has an explicit Session label");
            session.id
        };
        std::fs::create_dir_all(&bindings.home).expect("isolated home");
        let mut command = tokio::process::Command::new(&bindings.program);
        command
            .args(["app-server", "--listen", "stdio", "--config"])
            .arg(&bindings.config)
            .arg("--runtime-root")
            .arg(&bindings.runtime_root)
            .current_dir(&bindings.workspace)
            .env_clear()
            .env("HOME", &bindings.home)
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if bindings.execution {
            command
                .arg("--local-execution-session")
                .arg(session_id.as_str())
                .arg("--local-execution-workspace")
                .arg(bindings.workspace.canonicalize().expect("bound Workspace"));
        } else {
            command.arg("--local-session-root").arg(&bindings.workspace);
        }
        for (key, value) in environment {
            command.env(key, value);
        }
        let mut child = command.spawn().expect("spawn the rustx App Server");
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = BufReader::new(child.stdout.take().expect("stdout is piped")).lines();
        Self {
            child,
            stdin: Some(stdin),
            stdout,
            next_id: 1,
            session_id,
            target: None,
            notifications: VecDeque::new(),
            checkpoints: HashMap::new(),
            views: HashMap::new(),
        }
    }

    pub(crate) async fn call(&mut self, call: Method) -> Result<MethodResult, Failure> {
        let id = self.next_id;
        self.next_id += 1;
        let request = serde_json::to_string(&Request {
            jsonrpc: JsonRpcVersion::V2,
            id: RequestId::Integer(id),
            call,
        })
        .expect("serialize the request");
        tokio::time::timeout(LIVENESS, async {
            let stdin = self.stdin.as_mut().expect("the parent transport is open");
            stdin
                .write_all(format!("{request}\n").as_bytes())
                .await
                .expect("write");
            stdin.flush().await.expect("flush");
            loop {
                match self.read_record().await {
                    Record::Response(Response::Success(success)) => {
                        assert_eq!(success.id, RequestId::Integer(id), "responses correlate");
                        return Ok(success.result);
                    }
                    Record::Response(Response::Failure(failure)) => {
                        assert_eq!(failure.id, Some(RequestId::Integer(id)));
                        return Err(failure);
                    }
                    Record::Notification(notification) => {
                        self.notifications.push_back(notification.notification);
                    }
                }
            }
        })
        .await
        .expect("the parent must answer")
    }

    async fn read_record(&mut self) -> Record {
        let Some(record) = self
            .stdout
            .next_line()
            .await
            .expect("read a protocol record")
        else {
            let stderr = self.stderr().await;
            panic!(
                "the parent closed stdout (status={:?})\nstderr:\n{stderr}",
                self.child.try_wait().expect("poll the parent")
            );
        };
        let value: serde_json::Value = serde_json::from_str(&record).unwrap_or_else(|error| {
            panic!("stdout carries protocol records only: {record} ({error})")
        });
        if value.get("id").is_some() {
            Record::Response(serde_json::from_value(value).expect("a correlated response"))
        } else {
            Record::Notification(serde_json::from_value(value).expect("a notification"))
        }
    }

    pub(crate) async fn attach(&mut self) -> ViewSnapshot {
        let initialized = self
            .call(Method::Initialize(InitializeParams {
                protocol_version: rustx::app_server::protocol::APP_SERVER_PROTOCOL_VERSION,
                client: ClientIdentity {
                    name: "subagent-boundary".into(),
                    version: "1".into(),
                },
                presentation: PresentationCapabilities {
                    images: false,
                    questionnaires: false,
                    reviews: false,
                },
            }))
            .await;
        assert!(
            matches!(initialized, Ok(MethodResult::Initialized { .. })),
            "{initialized:?}"
        );
        let Ok(MethodResult::Session { session, .. }) = self
            .call(Method::SessionRead {
                session_id: self.session_id.clone(),
                browse: false,
            })
            .await
        else {
            panic!("Session projection")
        };
        let attached = self
            .call(Method::SessionAttach {
                thread_id: session.active_conversation_id,
            })
            .await;
        let Ok(MethodResult::Attached { target, .. }) = attached else {
            panic!("the parent Session attaches: {attached:?}");
        };
        self.target = Some(target);
        self.snapshot().await
    }

    pub(crate) fn target(&self) -> AttachmentTarget {
        self.target.clone().expect("the parent Session is attached")
    }

    pub(crate) async fn snapshot_with_cursor(&mut self) -> (ViewSnapshot, ViewCursor) {
        let target = self.target();
        match self
            .call(Method::SessionCheckpoint {
                target: target.clone(),
                trace_records: Vec::new(),
            })
            .await
        {
            Ok(MethodResult::Checkpoint { checkpoint }) => {
                let cursor = checkpoint.cursor;
                self.checkpoints
                    .insert((target, cursor), Arc::new((*checkpoint).clone()));
                (checkpoint.snapshot, cursor)
            }
            other => panic!("session/checkpoint must succeed: {other:?}"),
        }
    }

    pub(crate) async fn snapshot(&mut self) -> ViewSnapshot {
        self.snapshot_with_cursor().await.0
    }

    pub(crate) async fn capability_tools(
        &mut self,
    ) -> Vec<rustx::observation::capability_source::ViewTool> {
        let Ok(MethodResult::DomainPage { page: header }) = self
            .call(Method::Capability {
                target: self.target(),
            })
            .await
        else {
            panic!("capability source header")
        };
        let domain = "capabilities.tools";
        let total = header
            .collections
            .iter()
            .find(|row| row.domain == domain)
            .expect("advertised Tool source")
            .total;
        let mut offset = 0;
        let mut tools = Vec::new();
        loop {
            let Ok(MethodResult::CheckpointPage { page }) = self
                .call(Method::ConversationCheckpointPage {
                    target: self.target(),
                    agent_id: None,
                    cut: header.read_cut.clone(),
                    domain: domain.into(),
                    offset,
                    limit: 32,
                })
                .await
            else {
                panic!("exact native Tool page")
            };
            assert_eq!(page.read_cut, header.read_cut);
            assert_eq!(page.domain, domain);
            assert_eq!(page.total, total);
            assert!(page.items.len() <= 32);
            let previous = offset;
            for item in page.items {
                assert_eq!(item.offset, offset);
                let value = match item.value.filter(|_| !item.deferred) {
                    Some(value) => value,
                    None => {
                        self.selected_value(None, &header.read_cut, domain, offset, &[])
                            .await
                    }
                };
                tools.push(
                    rustx::observation::bounded::decode_domain_value(value)
                        .expect("original typed Tool definition"),
                );
                offset += 1;
            }
            assert_eq!(page.next_offset, (offset < total).then_some(offset));
            if page.next_offset.is_none() {
                assert_eq!(u64::try_from(tools.len()).unwrap(), total);
                return tools;
            }
            assert!(offset > previous, "Tool continuation advances");
        }
    }

    pub(crate) async fn selected_value(
        &mut self,
        agent_id: Option<rustx::runtime::identity::AgentId>,
        cut: &rustx::observation::cut::ViewSources,
        domain: &str,
        item_offset: u64,
        path: &[String],
    ) -> serde_json::Value {
        use base64::Engine;
        let mut offset = 0;
        let mut bytes = Vec::new();
        let mut readable_end = None;
        loop {
            let result = self
                .call(Method::ConversationCheckpointValueRead {
                    target: self.target(),
                    agent_id: agent_id.clone(),
                    cut: cut.clone(),
                    domain: domain.into(),
                    item_offset,
                    path: path.to_vec(),
                    offset,
                    max_bytes: 65_536,
                })
                .await;
            let Ok(MethodResult::CheckpointValueChunk { chunk }) = result else {
                panic!("original selected value: {result:?}")
            };
            assert_eq!(chunk.cut, *cut);
            assert_eq!(chunk.domain, domain);
            assert_eq!(chunk.item_offset, item_offset);
            assert_eq!(chunk.path, path);
            assert_eq!(chunk.offset, offset);
            assert_eq!(
                *readable_end.get_or_insert(chunk.readable_end),
                chunk.readable_end
            );
            assert_eq!(
                chunk.representation,
                rustx::session_view::checkpoint::CheckpointValueRepresentation::CanonicalJsonV1
            );
            let previous = offset;
            let part = base64::engine::general_purpose::STANDARD
                .decode(chunk.bytes_base64)
                .unwrap();
            assert!(part.len() <= 65_536);
            offset += u64::try_from(part.len()).unwrap();
            bytes.extend(part);
            assert_eq!(
                chunk.next_offset,
                (offset < chunk.readable_end).then_some(offset)
            );
            if chunk.next_offset.is_none() {
                assert_eq!(offset, chunk.readable_end);
                return serde_json::from_slice(&bytes).expect("complete original JSON value");
            }
            assert!(offset > previous, "original byte continuation advances");
        }
    }

    pub(crate) async fn start_turn(&mut self, text: &str) {
        let target = self.target();
        let started = self
            .call(Method::TurnStart {
                input_id: uuid::Uuid::new_v4().to_string(),
                target: target.input_target(),
                content: vec![UserInputBlock::Text(
                    rustx_transcript::message::content::TextBlock {
                        text: text.to_owned(),
                    },
                )],
            })
            .await;
        assert!(
            matches!(started, Ok(MethodResult::TurnInputAccepted { .. })),
            "turn/start must be accepted: {started:?}"
        );
    }

    pub(crate) async fn subscribe(&mut self, after_cursor: ViewCursor) {
        let target = self.target();
        let subscribed = self
            .call(Method::SessionSubscribe {
                target: target.clone(),
                after_cursor,
            })
            .await;
        let Ok(MethodResult::Subscribed {
            registration_id, ..
        }) = subscribed
        else {
            panic!("{subscribed:?}");
        };
        if let Some(base) = self.checkpoints.get(&(target.clone(), after_cursor)).cloned() {
            self.views.insert((target, registration_id), base);
        }
    }

    pub(crate) async fn next_view(
        &mut self,
    ) -> std::sync::Arc<rustx::session_view::checkpoint::ViewCheckpoint> {
        loop {
            let notification = match self.notifications.pop_front() {
                Some(notification) => notification,
                None => match self.read_record().await {
                    Record::Notification(notification) => notification.notification,
                    Record::Response(response) => panic!("uncorrelated response: {response:?}"),
                },
            };
            match notification {
                NotificationMethod::View {
                    target,
                    registration_id,
                    view,
                } => {
                    self.views
                        .insert((target, registration_id), Arc::clone(&view));
                    return view;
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
                    let view = Arc::new(delta.apply(base).expect("lossless parent ViewDelta"));
                    assert!(view.cursor > base.cursor, "ViewDelta cursor must advance");
                    self.views.insert(key, Arc::clone(&view));
                    return view;
                }
                _ => {}
            }
        }
    }

    /// The owner's explicit shutdown: SIGTERM drains the App Server; the
    /// process exits only after runtime settlement is proven or refused.
    pub(crate) async fn shutdown(mut self) -> (std::process::ExitStatus, String) {
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(
                i32::try_from(self.child.id().expect("parent pid")).unwrap(),
            ),
            nix::sys::signal::Signal::SIGTERM,
        )
        .expect("SIGTERM the parent");
        let mut stderr = self.child.stderr.take().expect("stderr is piped");
        let mut diagnostics = String::new();
        let (status, (), ()) = tokio::time::timeout(LIVENESS, async {
            tokio::join!(
                self.child.wait(),
                async {
                    while self
                        .stdout
                        .next_line()
                        .await
                        .expect("drain parent stdout")
                        .is_some()
                    {}
                },
                async {
                    use tokio::io::AsyncReadExt;
                    stderr
                        .read_to_string(&mut diagnostics)
                        .await
                        .expect("drain parent stderr");
                },
            )
        })
        .await
        .expect("the parent must exit after its explicit drain");
        drop(self.stdin.take());
        (status.expect("wait"), diagnostics)
    }

    pub(crate) fn close_input(&mut self) {
        drop(self.stdin.take());
    }

    async fn stderr(&mut self) -> String {
        let mut stderr = String::new();
        if let Some(mut handle) = self.child.stderr.take() {
            use tokio::io::AsyncReadExt;
            let _ = handle.read_to_string(&mut stderr).await;
        }
        stderr
    }
}

impl ParentBindings {
    pub(crate) fn under(root: &Path, workspace: &Path) -> Self {
        Self {
            config: root.join("rustx.toml"),
            runtime_root: root.join("private"),
            workspace: workspace.to_path_buf(),
            execution: false,
            program: PathBuf::from(env!("CARGO_BIN_EXE_rustx")),
            home: root.join("host"),
        }
    }
}
