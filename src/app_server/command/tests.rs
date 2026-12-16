use super::*;

#[test]
fn admitted_command_does_not_wait_for_revision_writer() {
    let commands = Arc::new(Commands::default());
    let session =
        crate::local_runtime::session::SessionId::new("ses_00000000-0000-7000-8000-000000000420");
    let endpoint = Arc::new(
        crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint::reserve_local_machine(
            &session,
            rustx_execution_protocol::EnvironmentId::new("local"),
            rustx_execution_protocol::Generation::new(std::num::NonZeroU64::MIN),
        )
        .unwrap(),
    );
    commands.state.lock().unwrap().active.insert(
        "admitted".into(),
        Arc::new(Entry {
            key: ProcessOperationKey {
                incarnation: rustx_execution_protocol::process::ServerIncarnation::generate(),
                session: rustx_execution_protocol::SessionId::new(session.as_str()),
                instance: rustx_execution_protocol::ClientInstanceId::new("client"),
                generation: rustx_execution_protocol::Generation::new(std::num::NonZeroU64::MIN),
                operation: OperationId::new(),
            },
            process_id: "admitted".into(),
            endpoint,
            cancellation: crate::runtime::CancellationSignal::new(),
            reconciled: std::sync::atomic::AtomicBool::new(false),
            next_input: tokio::sync::Mutex::new(1),
        }),
    );
    let (entered, writing) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let writer = commands.clone();
    let writer = std::thread::spawn(move || {
        writer.revisions.send_modify(|revision| {
            entered.send(()).unwrap();
            released.recv().unwrap();
            *revision += 1;
        });
    });
    writing.recv().unwrap();
    let (done, completed) = std::sync::mpsc::channel();
    let waiter = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(commands.admitted_for_test("admitted"));
        done.send(()).unwrap();
    });
    let observed = completed.recv_timeout(std::time::Duration::from_secs(2));
    release.send(()).unwrap();
    writer.join().unwrap();
    waiter.join().unwrap();
    assert!(
        observed.is_ok(),
        "native admission is observable while its revision publication is blocked"
    );
}

struct InputHold {
    process_id: String,
    entered: oneshot::Sender<()>,
    released: oneshot::Receiver<()>,
    mode: InputHoldMode,
}
static INPUT_HOLDS: Mutex<Vec<InputHold>> = Mutex::new(Vec::new());

#[derive(PartialEq, Eq)]
pub(super) enum InputHoldMode {
    Observe,
    ExpireCleanup,
    ExpireFirstPoll,
}

pub(crate) fn hold_input_receipt(id: &str) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
    install_input_hold(id, InputHoldMode::Observe)
}

pub(crate) fn hold_expired_input_cleanup(id: &str) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
    install_input_hold(id, InputHoldMode::ExpireCleanup)
}

pub(crate) fn hold_expired_input_poll(id: &str) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
    install_input_hold(id, InputHoldMode::ExpireFirstPoll)
}

fn install_input_hold(
    id: &str,
    mode: InputHoldMode,
) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
    let (entered, arrived) = oneshot::channel();
    let (resume, released) = oneshot::channel();
    INPUT_HOLDS.lock().unwrap().push(InputHold {
        process_id: id.to_owned(),
        entered,
        released,
        mode,
    });
    (arrived, resume)
}

pub(super) async fn pause_input_receipt(id: &str) -> InputHoldMode {
    let hold = {
        let mut holds = INPUT_HOLDS.lock().unwrap();
        holds
            .iter()
            .position(|hold| hold.process_id == id)
            .map(|index| holds.remove(index))
    };
    let Some(hold) = hold else {
        return InputHoldMode::Observe;
    };
    let _ = hold.entered.send(());
    let _ = hold.released.await;
    hold.mode
}

fn parameters() -> ExecParams {
    ExecParams {
        session_id: crate::local_runtime::session::SessionId::generate(),
        command: vec!["/bin/echo".into(), "hi".into()],
        cwd: "/workspace".into(),
        env: BTreeMap::new(),
        process_id: Some("fragmented".into()),
        tty: false,
        stream_stdin: false,
        stream_stdout_stderr: false,
        output_bytes_cap: None,
        timeout_seconds: None,
        size: None,
    }
}

#[test]
fn validate_accepts_the_bounded_shape() {
    assert!(validate(&parameters()).is_ok());
}

#[test]
fn command_timeout_round_trips_fractional_seconds_and_rejects_retired_input() {
    for (value, millis) in [(0.001, 1), (0.5, 500), (1.001, 1001), (3600.0, 3_600_000)] {
        let mut json = serde_json::to_value(parameters()).unwrap();
        json["timeout_seconds"] = serde_json::json!(value);
        let parsed: ExecParams = serde_json::from_value(json).unwrap();
        assert!(validate(&parsed).is_ok());
        assert_eq!(parsed.timeout_seconds.unwrap().as_millis(), millis);
        assert_eq!(
            serde_json::to_value(parsed).unwrap()["timeout_seconds"].as_f64(),
            Some(value)
        );
    }
    for (key, value) in [
        ("timeoutMs", 1000.0),
        ("timeout_seconds", 0.0001),
        ("timeout_seconds", -1.0),
    ] {
        let mut json = serde_json::to_value(parameters()).unwrap();
        json[key] = serde_json::json!(value);
        assert!(serde_json::from_value::<ExecParams>(json).is_err());
    }
}

#[test]
fn validate_rejects_malformed_parameters() {
    let mut params = parameters();
    params.command = Vec::new();
    assert!(validate(&params).is_err());
    let mut params = parameters();
    params.command[0] = String::new();
    assert!(validate(&params).is_err());
    let mut params = parameters();
    params.command[1] = "a\0b".into();
    assert!(validate(&params).is_err());
    let mut params = parameters();
    params.timeout_seconds = Some(Seconds::from_secs(0));
    assert!(validate(&params).is_err());
    let mut params = parameters();
    params.timeout_seconds = Some(Seconds::from_millis(3_600_001));
    assert!(validate(&params).is_err());
    let mut params = parameters();
    params.output_bytes_cap = Some(0);
    assert!(validate(&params).is_err());
    let mut params = parameters();
    params.output_bytes_cap = Some(262_145);
    assert!(validate(&params).is_err());
    let mut params = parameters();
    params.size = Some(TerminalSize { rows: 0, cols: 80 });
    params.tty = true;
    assert!(validate(&params).is_err());
    let mut params = parameters();
    params.size = Some(TerminalSize { rows: 24, cols: 80 });
    assert!(validate(&params).is_err());
    // Streaming or tty requires an explicit process identity.
    let mut params = parameters();
    params.tty = true;
    params.process_id = None;
    assert!(validate(&params).is_err());
    let mut params = parameters();
    params.stream_stdin = true;
    params.process_id = None;
    assert!(validate(&params).is_err());
}

#[test]
fn validate_rejects_runtime_owned_environment_keys() {
    for key in [
        "PATH",
        "HOME",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_KEY_9",
        "GIT_PAGER",
    ] {
        let mut params = parameters();
        params.env.insert(key.into(), Some("x".into()));
        assert!(
            validate(&params).is_err(),
            "runtime-owned key must be refused: {key}"
        );
    }
    let mut params = parameters();
    params.env.insert("AUTHORIZED".into(), Some("value".into()));
    assert!(validate(&params).is_ok());
}

#[tokio::test]
async fn controls_on_an_unknown_or_closed_process_are_refused() {
    let commands = Arc::new(Commands::default());
    assert_eq!(
        commands.terminate("missing"),
        Err(domain(ErrorData::EnvironmentResourceNotFound))
    );
    assert!(
        commands
            .resize("missing", TerminalSize { rows: 1, cols: 1 })
            .await
            .is_err()
    );
    commands.close();
    assert_eq!(
        commands.terminate("missing"),
        Err(domain(ErrorData::ConnectionClosed))
    );
}
