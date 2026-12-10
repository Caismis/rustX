//! One bounded filesystem owner for Skill requests and their cleanup.

use std::io;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Instant;

use rustx_execution_protocol::{ClientReply, ReadError, skills::Request};

use crate::{mutation::Arbitration, skills::UserSkills};

type Job = Box<dyn FnOnce() + Send>;

/// A data request and its following cleanup are the only queued jobs.
#[derive(Default)]
pub(super) struct Worker {
    sender: Mutex<Option<mpsc::SyncSender<Job>>>,
}

impl Worker {
    pub(super) fn submit(&self, job: impl FnOnce() + Send + 'static) -> io::Result<()> {
        let mut sender = self.sender.lock().expect("Skill worker");
        if sender.is_none() {
            let (requests, work) = mpsc::sync_channel::<Job>(2);
            std::thread::Builder::new()
                .name("execution-skill-resources".to_owned())
                .spawn(move || {
                    while let Ok(job) = work.recv() {
                        job();
                    }
                })?;
            *sender = Some(requests);
        }
        sender
            .as_ref()
            .expect("Skill worker started")
            .try_send(Box::new(job))
            .map_err(|_| io::ErrorKind::WouldBlock.into())
    }
}

#[derive(Default)]
struct State {
    disconnected: Option<Instant>,
    pending: bool,
    reply: Option<ClientReply>,
}

/// Control observation and a resource reply race under one short-lived lock.
#[derive(Default)]
pub(super) struct Lane {
    state: Mutex<State>,
    changed: Condvar,
}

impl Lane {
    pub(super) fn disconnect(&self, grant: &Arbitration) -> Instant {
        let mut state = self.state.lock().expect("Skill lane");
        let observed = *state.disconnected.get_or_insert_with(Instant::now);
        grant.request_revoke();
        state.reply = None;
        self.changed.notify_all();
        observed
    }

    pub(super) fn dispatch(
        self: &Arc<Self>,
        worker: &Worker,
        registry: Arc<Mutex<UserSkills>>,
        request: Request,
        grant: Arc<Arbitration>,
    ) -> io::Result<ClientReply> {
        self.dispatch_work(worker, grant, move |grant| {
            registry.lock().expect("User Skills").reply(&request, grant)
        })
    }

    pub(super) fn dispatch_work(
        self: &Arc<Self>,
        worker: &Worker,
        grant: Arc<Arbitration>,
        dispatch: impl FnOnce(&Arbitration) -> ClientReply + Send + 'static,
    ) -> io::Result<ClientReply> {
        let mut state = self.state.lock().expect("Skill lane");
        if state.disconnected.is_some() || state.pending {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        state.pending = true;
        let completion = self.clone();
        if let Err(error) = worker.submit(move || {
            let reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if grant.check_grant().is_err() {
                    return ClientReply::Error {
                        kind: ReadError::Unavailable,
                    };
                }
                dispatch(&grant)
            }));
            // A panic may follow an irreversible publication. Retire the lane
            // without a logical reply so a mutating Host exchange stays unknown.
            let reply = if let Ok(reply) = reply {
                Some(reply)
            } else {
                completion.disconnect(&grant);
                None
            };
            let mut state = completion.state.lock().expect("Skill lane");
            state.pending = false;
            if state.disconnected.is_none() {
                state.reply = reply;
            }
            completion.changed.notify_all();
        }) {
            state.pending = false;
            return Err(error);
        }
        loop {
            if state.disconnected.is_some() {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            if let Some(reply) = state.reply.take() {
                return Ok(reply);
            }
            state = self.changed.wait(state).expect("Skill lane");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::time::Duration;

    use rustx_execution_protocol::machine::{ContextId, MachineAdmission, MachineRequest};
    use rustx_execution_protocol::transport::{read_record, write_record};
    use rustx_execution_protocol::{
        ClientInstanceId, ClientRequest, ControlPoll, ControlTurn, DecimalU64, EnvironmentId,
        Generation, PROTOCOL_VERSION, PairingNonce, SessionId,
    };
    use rustx_execution_transport::RecordChannel;

    const FIXTURE: &str = "RUSTX_TEST_SKILL_DISCONNECT_HOME";

    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    #[ignore = "subprocess fixture for an already dispatched filesystem request"]
    fn blocked_dispatch_process_fixture() {
        let home = std::env::var_os(FIXTURE).unwrap();
        let home = Path::new(&home);
        let mut skills = UserSkills::from_home(Some(home.to_path_buf()));
        let grant = Arbitration::new();
        for request in [
            Request::BeginSync {
                authority: "a".repeat(64),
            },
            Request::BeginPackage {
                version: "b".repeat(64),
            },
        ] {
            skills.dispatch(&request, &grant).unwrap();
        }
        let (entered, started) = mpsc::channel();
        let (release, held) = mpsc::channel::<()>();
        // The child exits while its resource worker remains physically held.
        std::mem::forget(release);
        skills.hold_dispatch_for_test(entered, held);
        let marker = home.join("entered");
        std::thread::spawn(move || {
            started.recv().unwrap();
            fs::write(marker, b"dispatched").unwrap();
        });
        let pair = crate::Pair {
            data: RecordChannel::unix(UnixStream::connect(home.join("data.sock")).unwrap()),
            control: RecordChannel::unix(UnixStream::connect(home.join("control.sock")).unwrap()),
            challenge: PairingNonce::from_bytes([0; PairingNonce::LENGTH]),
            admission: MachineAdmission {
                version: PROTOCOL_VERSION,
                server_incarnation: rustx_execution_protocol::process::ServerIncarnation::generate(
                ),
                environment: EnvironmentId::new("env"),
                instance: ClientInstanceId::new("client"),
                generation: Generation::try_from(1u64).unwrap(),
            },
        };
        let plugin_access = skills.plugin_access();
        let machine = crate::machine::Machine::new(
            pair.admission.clone(),
            crate::machine::paths_for_test(home),
            crate::mcp_environment::Grants::default(),
            Arc::new(Mutex::new(skills)),
            plugin_access,
        );
        assert_eq!(
            crate::serve_machine_with_cleanup(
                pair,
                machine,
                |_| panic!("a replacement cannot precede the admitted request's settlement"),
                &Arc::new(crate::ClientRevocation::default()),
                Duration::from_millis(150),
                || Ok(()),
            ),
            Err("unresolved User Skill transfer cleanup".into()),
        );
    }

    #[test]
    fn panic_after_skill_publication_retires_lane_without_a_known_reply() {
        let home = tempfile::tempdir().unwrap();
        let mut skills = UserSkills::from_home(Some(home.path().to_path_buf()));
        let grant = Arc::new(Arbitration::new());
        for request in [
            Request::BeginSync {
                authority: "a".repeat(64),
            },
            Request::BeginPackage {
                version: "b".repeat(64),
            },
        ] {
            skills.dispatch(&request, &grant).unwrap();
        }
        skills.panic_after_dispatch_for_test();
        let registry = Arc::new(Mutex::new(skills));
        let lane = Arc::new(Lane::default());
        let worker = Worker::default();
        let result = lane.dispatch(&worker, registry.clone(), Request::Publish, grant.clone());
        assert!(
            result.is_err(),
            "a physical crossing cannot become a retryable logical failure"
        );
        assert!(grant.is_revoked());
        assert!(
            home.path()
                .join("rustx/.agents/skills/.rustx-sync")
                .join("a".repeat(64))
                .join("b".repeat(64))
                .is_dir()
        );
        assert!(
            !Arc::new(crate::skills::SkillCleanup::default()).reset_by(
                registry,
                &worker,
                Instant::now() + Duration::from_secs(5),
            ),
            "poisoned mutation ownership cannot be reported as a successful reset"
        );
    }

    fn accept(listener: &UnixListener) -> UnixStream {
        listener.set_nonblocking(true).unwrap();
        let cutoff = Instant::now() + Duration::from_secs(5);
        loop {
            match listener.accept() {
                Ok((stream, _)) => return stream,
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < cutoff =>
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("fixture did not connect: {error}"),
            }
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)] // Verify the disconnect and recovery against one journal.
    fn dispatched_skill_io_does_not_extend_disconnect_retention_or_escape_to_a_new_bind() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let data = UnixListener::bind(home.join("data.sock")).unwrap();
        let control = UnixListener::bind(home.join("control.sock")).unwrap();
        let mut child = ChildGuard(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "skill_worker::tests::blocked_dispatch_process_fixture",
                    "--ignored",
                    "--nocapture",
                ])
                .env(FIXTURE, &home)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let mut data = accept(&data);
        let mut control = accept(&control);
        data.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        control
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let poll: ControlPoll = read_record(&mut control).unwrap();
        write_record(
            &mut control,
            &ControlTurn {
                sequence: poll.sequence,
                health: poll.health,
                request: None,
            },
        )
        .unwrap();
        let context = ContextId {
            session: SessionId::new("blocked-skill"),
            generation: Generation::try_from(1u64).unwrap(),
        };
        write_record(
            &mut data,
            &MachineRequest::OpenContext {
                context: context.clone(),
                workspace: home.clone(),
                expected: None,
            },
        )
        .unwrap();
        assert_eq!(
            read_record::<ClientReply>(&mut data).unwrap(),
            ClientReply::ContextOpened
        );
        write_record(
            &mut data,
            &MachineRequest::Session {
                context,
                request: ClientRequest::UserSkills(Request::BeginFile {
                    path: "SKILL.md".into(),
                    length: DecimalU64::new(1),
                    executable: false,
                }),
            },
        )
        .unwrap();
        let cutoff = Instant::now() + Duration::from_secs(5);
        while !home.join("entered").exists() && Instant::now() < cutoff {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            home.join("entered").is_file(),
            "the Skill request entered filesystem dispatch"
        );
        let lost = Instant::now();
        drop(control);
        assert!(
            read_record::<ClientReply>(&mut data).is_err(),
            "no stale reply crosses a disconnected lane"
        );
        let cutoff = lost + Duration::from_secs(2);
        let status = loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                break status;
            }
            assert!(
                Instant::now() < cutoff,
                "in-flight filesystem work extended the disconnect deadline"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(status.success());
        let owner = home
            .join("rustx/.agents/skills/.rustx-sync")
            .join("a".repeat(64));
        assert!(
            fs::read_dir(&owner)
                .unwrap()
                .any(|entry| entry.unwrap().path().is_dir())
        );
        let mut rebound = UserSkills::from_home(Some(home.clone()));
        rebound
            .dispatch(
                &Request::BeginSync {
                    authority: "a".repeat(64),
                },
                &Arbitration::new(),
            )
            .unwrap();
        assert!(
            fs::read_dir(owner).unwrap().all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".stage-")),
            "next bind recovers only the abandoned private journal"
        );
        assert!(rebound.close());
    }
}
