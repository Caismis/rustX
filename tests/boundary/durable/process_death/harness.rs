//! The parent side of the FND-06 conformance harness.
//!
//! A [`Lab`] owns one temporary root that holds everything a real child
//! runtime needs — a model catalog, a runtime configuration, a model-visible
//! workspace with project instructions and a Skill, and a runtime-private
//! root containing the durable conversation database. The parent can edit
//! every one of those files while a child is running, which is exactly what
//! the FND-01 resource-authority cases require.
//!
//! [`Child`] is one spawned child process plus its control channel. The two
//! rendezvous a test uses are:
//!
//! ```text
//! wait_reached(boundary)  the child is parked inside a durable transition
//! wait_note(text)         the child announced a fact and is blocked reading
//! ```
//!
//! Both are exact happens-after proofs, so [`Child::sigkill`] always kills a
//! process that is provably not executing durable work.
//!
//! [`Durable`] is the post-mortem view: it reopens the same database the dead
//! child owned and exposes the durable authority plus real recovery.

use rustx::durable::{CanonicalStore, JournalStore, PublicationStore, RequestStore};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child as OsChild, Command, Stdio};
use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};

use crate::durable::{
    ConversationStore, SqliteConversationStore, TRANSCRIPT_BOOTSTRAP_PAGE_LIMIT, TranscriptEntry,
};
use crate::events::types::{RuntimeEvent, RuntimeEventEnvelope};
use crate::message::types::MessageBlock;
use crate::model::RequestSnapshot;
use crate::runtime::identity::ConversationId;
use crate::runtime::process_death::{CONTROL_ENV, GATE_ENV, GATE_NTH_ENV};
use crate::runtime::recovery::{RecoveryReport, recover};
use crate::runtime::types::RuntimeClock;
use rustx::local_runtime::session::{SessionCatalog, SessionId, SessionNode};

use super::{CHILD_TEST, ROOT_ENV, SCENARIO_ENV};

pub(crate) const LIVENESS: std::time::Duration = std::time::Duration::from_mins(2);

pub(crate) const CONVERSATION: &str = "conv_0199c989-03a0-7000-8000-000000000001";

pub(super) fn lab_database(runtime_root: &Path) -> PathBuf {
    runtime_root.join("sessions/ses_0199c989-03a0-7000-8000-000000000001/store.sqlite")
}

pub(crate) const MODEL: &str = "fixture/fnd06";

#[derive(Debug, Clone, Copy)]
pub(crate) struct FixedClock;

impl RuntimeClock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 8, 25, 12, 0, 0)
            .single()
            .expect("valid fixed time")
    }
}

pub(super) fn runtime_json(force_ask: bool, include_todo: bool) -> String {
    toml::to_string_pretty(&serde_json::json!({
        "agent_id": "agent-fnd06",
        "providers": {"fixture": {"protocol":"openai_chat_completions","base_url": "https://fixture.invalid/v1", "api_key": "fixture-key-fixture"}},
        "models": {MODEL: {"provider": "fixture", "id": "fnd06", "context_window": 1_000_000, "max_output_tokens": 4096, "capabilities": {"input_modalities": ["text"], "output_modalities": ["text"]}, "compat": {"chat_reasoning_replay": "omit"}}},
        "agent": {"model": {"model": MODEL}, "tools": {"mode":"direct", "native": {"read":"direct","bash":"direct", "todo":if include_todo {"direct"} else {"disabled"}}}, "context":{"time":{"enabled":true}}, "agents": ["explore"], "skills": "all"},
        "approval_mode": if force_ask { "plan" } else { "full_access" },
        "subagents": {"max_concurrent": 4}
    }))
    .unwrap()
}

pub(crate) fn write_runtime_config_with_todo(root: &Path) {
    crate::launch_fixture::write_document(&root.join("rustx.toml"), &runtime_json(false, true));
}

pub(crate) fn write_runtime_config_with_goal(root: &Path) {
    let mut document: serde_json::Value =
        rustx::toml_authoring::parse(runtime_json(false, false).as_bytes()).unwrap();
    document["agent"]["tools"]["native"]["goal"] = serde_json::json!("direct");
    crate::launch_fixture::write_document(
        &root.join("rustx.toml"),
        &toml::to_string_pretty(&document).unwrap(),
    );
}

/// Writes one project Workflow definition, its workflow-only reviewer profile,
/// and the canonical external `ProviderEmulator` model catalog into `rustx.toml`.
pub(crate) fn write_emulator_workflow_config(
    lab: &Lab,
    openai_base_url: &str,
    id: &str,
    yaml: &str,
) {
    let workflows = lab.workspace().join(".agents/workflows");
    std::fs::create_dir_all(&workflows).expect("workflows directory");
    std::fs::write(workflows.join(format!("{id}.yaml")), yaml).expect("write workflow yaml");
    let reviewer_dir = lab.workspace().join(".agents/agents/reviewer");
    std::fs::create_dir_all(&reviewer_dir).expect("reviewer profile directory");
    std::fs::write(
        lab.workspace().join(".agents/agents/reviewer.toml"),
        "description = \"The Workflow-only reviewer.\"\ninstructions = \"Review requests carefully.\\n\"\n",
    )
    .expect("reviewer profile toml");
    let mut document: serde_json::Value =
        rustx::toml_authoring::parse(runtime_json(false, false).as_bytes()).unwrap();
    document["providers"] = serde_json::json!({
        "emulator": {
            "protocol": "openai_chat_completions",
            "base_url": openai_base_url,
            "api_key": "issue552-secret"
        }
    });
    document["models"] = serde_json::json!({
        "emulator/workflow-model": {
            "provider": "emulator",
            "id": "workflow-model",
            "context_window": 128_000,
            "max_output_tokens": 1024,
            "capabilities": {
                "input_modalities": ["text"],
                "output_modalities": ["text"]
            },
            "compat": { "chat_reasoning_replay": "omit" }
        }
    });
    document["agent"]["model"]["model"] = serde_json::json!("emulator/workflow-model");
    document["agent"]["tools"]["native"] = serde_json::json!({"read":"direct"});
    document["agent"]["agents"] = serde_json::json!([]);
    document["agent"]["workflows"] = serde_json::json!([]);
    crate::launch_fixture::write_document(
        &lab.root().join("rustx.toml"),
        &toml::to_string_pretty(&document).unwrap(),
    );
    crate::launch_fixture::write_document(
        &lab.workspace().join("rustx.toml"),
        &format!("approval_mode = \"full_access\"\n[agent]\nworkflows = [\"{id}\"]\n"),
    );
}

pub(crate) struct Lab {
    dir: tempfile::TempDir,
}

impl Lab {
    pub(crate) fn new() -> Self {
        let dir = tempfile::tempdir().expect("FND-06 lab directory");
        let lab = Self { dir };
        std::fs::create_dir_all(lab.workspace().join(".agents/skills/alpha"))
            .expect("skill directory");
        std::fs::create_dir_all(lab.workspace().join(".agents/agents/explore"))
            .expect("subagent resources");
        std::fs::write(
            lab.workspace().join(".agents/agents/explore.toml"),
            "description = 'Read-only exploration'\ninstructions = 'Answer the delegated task with your own capabilities.'\n[tools]\nnative = {read = 'direct'}\n",
        )
        .expect("explore instructions");
        std::fs::create_dir_all(lab.root().join("private")).expect("runtime-private root");
        lab.write_runtime_config(false);
        lab.write_project_instructions("R1 project instructions.");
        lab.write_skill_frontmatter("alpha", "R1 alpha summary");
        std::fs::write(lab.workspace().join("note.txt"), "R1 note body\n").expect("note.txt");
        lab
    }

    pub(crate) fn root(&self) -> &Path {
        self.dir.path()
    }

    pub(crate) fn workspace(&self) -> PathBuf {
        self.root().join("workspace")
    }

    pub(crate) fn database(&self) -> PathBuf {
        lab_database(&self.root().join("private"))
    }

    pub(crate) fn write_runtime_config(&self, force_ask: bool) {
        crate::launch_fixture::write_document(
            &self.root().join("rustx.toml"),
            &runtime_json(force_ask, false),
        );
    }

    pub(crate) fn write_divergent_full_access_config(&self) {
        let mut document: serde_json::Value =
            rustx::toml_authoring::parse(runtime_json(false, false).as_bytes()).unwrap();
        document["subagents"]["max_concurrent"] = serde_json::json!(5);
        crate::launch_fixture::write_document(
            &self.root().join("rustx.toml"),
            &toml::to_string_pretty(&document).unwrap(),
        );
    }

    pub(crate) fn write_project_instructions(&self, body: &str) {
        std::fs::write(self.workspace().join("AGENTS.md"), format!("{body}\n")).expect("AGENTS.md");
    }

    pub(crate) fn write_skill_frontmatter(&self, name: &str, description: &str) {
        self.write_skill(name, description, &format!("{description} body"));
    }

    pub(crate) fn write_skill(&self, name: &str, description: &str, body: &str) {
        let dir = self.workspace().join(".agents/skills").join(name);
        std::fs::create_dir_all(&dir).expect("skill directory");
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}\n---\n\n{body}\n"),
        )
        .expect("SKILL.md");
    }

    pub(crate) fn remove_skill(&self, name: &str) {
        std::fs::remove_dir_all(self.workspace().join(".agents/skills").join(name))
            .expect("remove skill package");
    }

    pub(crate) fn spawn(&self, scenario: &str, gate: Option<&str>) -> Child {
        self.spawn_nth(scenario, gate, 1)
    }

    pub(crate) fn spawn_nth(&self, scenario: &str, gate: Option<&str>, nth: usize) -> Child {
        let (control_directory, socket, listener) = control_listener();
        let mut command = Command::new(std::env::current_exe().expect("test binary"));
        command
            .args([
                "--exact",
                CHILD_TEST,
                "--ignored",
                "--quiet",
                "--nocapture",
                "--test-threads",
                "1",
            ])
            .env(SCENARIO_ENV, scenario)
            .env(ROOT_ENV, self.root())
            .env(CONTROL_ENV, &socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0);
        if let Some(gate) = gate {
            command
                .env(GATE_ENV, gate)
                .env(GATE_NTH_ENV, nth.to_string());
        }
        let mut process = command.spawn().expect("spawn the FND-06 child");
        let stderr = process.stderr.take();
        let control = match accept_within(&listener, &mut process, LIVENESS) {
            Ok(control) => control,
            Err(reason) => {
                let _ = process.kill();
                let _ = process.wait();
                panic!("{reason}\n--- child stderr ---\n{}", drain(stderr));
            }
        };
        control
            .set_read_timeout(Some(LIVENESS))
            .expect("control read timeout");
        let writer = control.try_clone().expect("control writer");
        Child {
            _control_directory: control_directory,
            pid: process.id(),
            process: Some(process),
            stderr,
            reader: BufReader::new(control),
            writer,
        }
    }

    pub(crate) fn durable(&self) -> Durable {
        Self::durable_at(&ConversationId::new(CONVERSATION), &self.database())
    }

    pub(crate) fn durable_at(conversation: &ConversationId, path: &Path) -> Durable {
        let store = SqliteConversationStore::open(conversation.clone(), path)
            .expect("reopen the durable conversation");
        Durable {
            store: Arc::new(store),
        }
    }

    pub(crate) fn catalog(&self) -> SessionCatalog {
        SessionCatalog::open_existing(&self.root().join("private"))
            .expect("read the native Session catalog")
            .expect("a native Session catalog was published")
    }

    pub(crate) fn source_lineage(&self) -> (SessionId, ConversationId) {
        let catalog = self.catalog();
        let session = catalog.persisted_session_ids()[0].clone();
        let conversation = catalog.node_page(&session, 0, 1).unwrap().nodes[0]
            .conversation_id
            .clone();
        (session, conversation)
    }

    pub(crate) fn seeded_cut(&self) -> (SessionId, ConversationId) {
        let mut seeds = Vec::new();
        for session in std::fs::read_dir(self.root().join("private/sessions"))
            .unwrap()
            .flatten()
        {
            let database = session.path().join("store.sqlite");
            if !database.is_file() {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(session.path().join("conversations")) else {
                continue;
            };
            for conversation in entries.flatten() {
                let id = ConversationId::new(conversation.file_name().to_str().unwrap());
                let Ok(store) = SqliteConversationStore::open_existing(id.clone(), &database)
                else {
                    continue;
                };
                let durable = Durable {
                    store: Arc::new(store),
                };
                if durable.canonical().len() == super::conformance::CUT_SHAPES.len()
                    && durable.journal().is_empty()
                {
                    seeds.push((SessionId::new(session.file_name().to_str().unwrap()), id));
                }
            }
        }
        assert_eq!(seeds.len(), 1, "exactly one complete unpublished cut seed");
        seeds.pop().unwrap()
    }

    pub(crate) fn lineage(&self, session: &SessionId, conversation: &ConversationId) -> Durable {
        let path = self.catalog().database_path(session);
        Self::durable_at(conversation, &path)
    }

    pub(crate) fn catalog_names(&self, conversation: &ConversationId) -> bool {
        self.catalog().names_conversation(conversation)
    }

    pub(crate) fn session_node(&self, id: &SessionId) -> (SessionId, SessionNode) {
        (id.clone(), self.catalog().lineage(id, None).unwrap().0)
    }
}

fn accept_within(
    listener: &UnixListener,
    process: &mut OsChild,
    bound: std::time::Duration,
) -> Result<UnixStream, String> {
    listener
        .set_nonblocking(true)
        .expect("non-blocking control listener");
    let deadline = std::time::Instant::now() + bound;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream
                    .set_nonblocking(false)
                    .expect("blocking control stream");
                return Ok(stream);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if let Ok(Some(status)) = process.try_wait() {
                    return Err(format!(
                        "the FND-06 child exited with {status:?} before it connected"
                    ));
                }
                if std::time::Instant::now() >= deadline {
                    return Err("the FND-06 child never connected to its control socket".to_owned());
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(error) => return Err(format!("FND-06 control accept failed: {error}")),
        }
    }
}

fn drain(stderr: Option<std::process::ChildStderr>) -> String {
    let Some(mut stderr) = stderr else {
        return String::new();
    };
    let mut buffer = String::new();
    let _ = std::io::Read::read_to_string(&mut stderr, &mut buffer);
    buffer
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ChildLine {
    Reached(String),
    Note(String),
}

pub(crate) struct Child {
    _control_directory: tempfile::TempDir,
    pid: u32,
    process: Option<OsChild>,
    stderr: Option<std::process::ChildStderr>,
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Child {
    fn next_line(&mut self) -> ChildLine {
        let mut line = String::new();
        let read = match self.reader.read_line(&mut line) {
            Ok(read) => read,
            Err(error) => {
                let stderr = self.take_stderr();
                panic!(
                    "the FND-06 child control channel failed: {error}\n--- child stderr ---\n{stderr}"
                );
            }
        };
        if read == 0 {
            let stderr = self.take_stderr();
            panic!(
                "the FND-06 child exited before it announced anything\n--- child stderr ---\n{stderr}"
            );
        }
        let value: serde_json::Value =
            serde_json::from_str(line.trim_end()).expect("a JSON control line");
        match value["kind"].as_str() {
            Some("reached") => ChildLine::Reached(
                value["boundary"]
                    .as_str()
                    .expect("a boundary name")
                    .to_owned(),
            ),
            Some("note") => {
                ChildLine::Note(value["text"].as_str().expect("a note text").to_owned())
            }
            other => panic!("unexpected FND-06 control line kind {other:?}"),
        }
    }

    pub(crate) fn wait_reached(&mut self, boundary: &str) {
        loop {
            match self.next_line() {
                ChildLine::Reached(reached) => {
                    assert_eq!(reached, boundary, "the child parked at another boundary");
                    return;
                }
                ChildLine::Note(_) => {}
            }
        }
    }

    pub(crate) fn wait_note(&mut self, note: &str) {
        loop {
            match self.next_line() {
                ChildLine::Note(text) if text == note => return,
                ChildLine::Note(_) => {}
                ChildLine::Reached(boundary) => {
                    panic!("the child parked at {boundary} while {note} was expected")
                }
            }
        }
    }

    pub(crate) fn resume_until(&mut self, note: &str) {
        loop {
            match self.next_line() {
                ChildLine::Note(text) if text == note => return,
                ChildLine::Note(_) => self.resume(),
                ChildLine::Reached(boundary) => {
                    panic!("the child parked at {boundary} while {note} was expected")
                }
            }
        }
    }

    pub(crate) fn wait_note_prefixed(&mut self, prefix: &str) -> String {
        loop {
            match self.next_line() {
                ChildLine::Note(text) if text.starts_with(prefix) => return text,
                ChildLine::Note(_) => {}
                ChildLine::Reached(boundary) => {
                    panic!("the child parked at {boundary} while {prefix}… was expected")
                }
            }
        }
    }

    pub(crate) fn resume(&mut self) {
        writeln!(self.writer, "{{\"kind\":\"go\"}}").expect("resume the FND-06 child");
        self.writer.flush().expect("flush the resume command");
    }

    fn take_stderr(&mut self) -> String {
        if let Some(mut process) = self.process.take() {
            let _ = process.kill();
            let _ = process.wait();
        }
        drain(self.stderr.take())
    }

    /// Kills the child's whole process group and reaps it.
    ///
    /// This is the process-death boundary itself. `SIGKILL` is uncatchable, so
    /// the child runs no shutdown path, flushes nothing, and settles nothing:
    /// whatever the durable authority holds afterwards was committed before
    /// the signal.
    pub(crate) fn sigkill(&mut self) {
        let Some(mut process) = self.process.take() else {
            return;
        };
        let group =
            nix::unistd::Pid::from_raw(i32::try_from(self.pid).expect("a representable child pid"));
        let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL);
        let status = process.wait().expect("reap the FND-06 child");
        assert!(
            status.code().is_none(),
            "the FND-06 child exited on its own with {status:?} instead of being killed"
        );
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if let Some(mut process) = self.process.take() {
            let group = nix::unistd::Pid::from_raw(i32::try_from(self.pid).unwrap_or(-1));
            let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL);
            let _ = process.wait();
        }
    }
}

pub(crate) struct Durable {
    store: Arc<SqliteConversationStore>,
}

impl Durable {
    pub(crate) fn store(&self) -> &dyn ConversationStore {
        self.store.as_ref()
    }

    pub(crate) fn journal(&self) -> Vec<RuntimeEventEnvelope> {
        const PAGE: usize = 64;
        let mut cursor = None;
        let mut events = Vec::new();
        loop {
            let page = self
                .store
                .read_events(cursor, PAGE)
                .expect("Event Journal page");
            if page.events.is_empty() {
                break;
            }
            events.extend(page.events);
            cursor = page.next_sequence;
        }
        events
    }

    pub(crate) fn sequence_of(&self, predicate: impl Fn(&RuntimeEvent) -> bool) -> Option<u64> {
        self.journal()
            .into_iter()
            .find(|envelope| predicate(&envelope.event))
            .map(|envelope| envelope.sequence)
    }

    pub(crate) fn has_event(&self, predicate: impl Fn(&RuntimeEvent) -> bool) -> bool {
        self.journal()
            .iter()
            .any(|envelope| predicate(&envelope.event))
    }

    pub(crate) fn count_events(&self, predicate: impl Fn(&RuntimeEvent) -> bool) -> usize {
        self.journal()
            .iter()
            .filter(|envelope| predicate(&envelope.event))
            .count()
    }

    pub(crate) fn canonical(&self) -> Vec<MessageBlock> {
        self.store.load_canonical().expect("canonical ledger")
    }

    pub(crate) fn surface(&self) -> Vec<MessageBlock> {
        let head = self.store.load_head().expect("durable head");
        self.store
            .load_messages(&head.active_message_ids)
            .expect("surface messages")
    }

    pub(crate) fn request_snapshots(&self) -> Vec<RequestSnapshot> {
        let mut cursor = None;
        let mut snapshots = Vec::new();
        loop {
            let page = self
                .store
                .read_request_snapshots(cursor, 32)
                .expect("request snapshot page");
            if page.snapshots.is_empty() {
                break;
            }
            snapshots.extend(page.snapshots);
            cursor = page.next_sequence;
        }
        snapshots
    }

    pub(crate) fn transcript(&self) -> Vec<TranscriptEntry> {
        self.store
            .load_transcript_page(None, TRANSCRIPT_BOOTSTRAP_PAGE_LIMIT)
            .expect("transcript page")
            .entries
    }

    pub(crate) fn unsettled_publications(
        &self,
    ) -> Vec<crate::publication::PublicationStreamRecord> {
        self.store
            .load_unsettled_publication_streams()
            .expect("unsettled publication streams")
    }

    pub(crate) fn recover(&self) -> RecoveryReport {
        recover(self.store.as_ref(), &FixedClock).expect("recovery succeeds")
    }
}

/// Native addresses deliberately avoid scenario names and the platform TMPDIR.
fn control_listener() -> (tempfile::TempDir, std::path::PathBuf, UnixListener) {
    let directory = tempfile::Builder::new()
        .prefix("rx-")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = directory.path().join("c");
    let listener = UnixListener::bind(&socket).expect("FND-06 control listener");
    (directory, socket, listener)
}

#[test]
fn native_control_paths_are_bounded_and_independently_owned() {
    use std::os::unix::ffi::OsStrExt;
    let (first, first_path, first_listener) = control_listener();
    let (second, second_path, second_listener) = control_listener();
    assert_ne!(first_path, second_path);
    for path in [&first_path, &second_path] {
        assert!(
            path.as_os_str().as_bytes().len() < 104,
            "Darwin sockaddr_un limit"
        );
    }
    let _first_client = UnixStream::connect(&first_path).unwrap();
    let _first_peer = first_listener.accept().unwrap();
    drop(first);
    assert!(!first_path.exists());
    assert!(second_path.exists());
    let _second_client = UnixStream::connect(&second_path).unwrap();
    let _second_peer = second_listener.accept().unwrap();
    drop(second);
    assert!(!second_path.exists());
}
