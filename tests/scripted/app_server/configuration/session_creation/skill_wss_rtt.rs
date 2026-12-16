//! Cold Skill readiness over real TLS/WSS with controlled propagation delay.

use super::{Fixture, bounded, skill_review_regressions::admit_wss_pair};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::net::SocketAddr;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rustx_execution_protocol::process::{
    OperationId, OperationState, ProcessProgram, ProcessReply, ProcessRequest, ProcessSpec,
    ProcessStdin, ProcessStream,
};
use rustx_execution_protocol::skills::{
    BatchEntry, MAX_BATCH_BYTES, MAX_BATCH_ENTRIES, MAX_PACKAGE_ENTRIES, MAX_SKILL_BYTES,
    MAX_SKILL_CHUNK_BYTES, Request,
};
use rustx_execution_protocol::transport::{MAX_RECORD_BYTES, read_record, write_record};
use rustx_execution_protocol::{Bootstrap, BootstrapEndpoint, MAX_ENCODED_FRAME_BYTES};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};

const MIB: u64 = 1024 * 1024;
const ONE_WAY: Duration = Duration::from_millis(10);
const READ_BYTES: usize = 64 * 1024;
const QUEUE_SLOTS: usize = 128;
const GUIDE: &[u8] = b"---\nname: guide\ndescription: Cold WSS guide\n---\nRemote instructions.\n";

const READBACK_SCRIPT: &str = r"import hashlib,json,os,sys
result=[]
for path in sys.argv[1:]:
 with open(path,'rb') as file:
  stat=os.fstat(file.fileno())
  head=file.read(96)
  file.seek(-96,2)
  tail=file.read(96)
  file.seek(0)
  digest=hashlib.sha256()
  for chunk in iter(lambda:file.read(1024*1024),b''):
   digest.update(chunk)
  result.append(dict(size=stat.st_size,device=stat.st_dev,inode=stat.st_ino,sha256=digest.hexdigest(),head_hex=head.hex(),tail_hex=tail.hex()))
print(json.dumps(result))
";

const MANIFEST_SCRIPT: &str = r"import hashlib,json,os,stat,sys
manifest=hashlib.sha256()
devices=set()
total=0
entries=sorted(os.scandir(sys.argv[1]),key=lambda entry:entry.name)
for entry in entries:
 with os.fdopen(os.open(entry.path,os.O_RDONLY|os.O_NOFOLLOW),'rb') as file:
  metadata=os.fstat(file.fileno())
  assert stat.S_ISREG(metadata.st_mode)
  devices.add(metadata.st_dev)
  digest=hashlib.sha256()
  for chunk in iter(lambda:file.read(1024*1024),b''):
   digest.update(chunk)
  total+=metadata.st_size
  manifest.update((entry.name+'\0'+str(metadata.st_size)+'\0'+digest.hexdigest()+'\n').encode('utf-8'))
print(json.dumps(dict(entries=len(entries),bytes=total,devices=sorted(devices),manifest_sha256=manifest.hexdigest())))
";

#[derive(Default)]
struct Direction {
    bytes: AtomicU64,
    queued: AtomicU64,
    high_water: AtomicU64,
    full_queue: AtomicU64,
}

impl Direction {
    fn sample(&self) -> serde_json::Value {
        serde_json::json!({
            "wire_bytes": self.bytes.load(Ordering::Relaxed),
            "queued_bytes_at_sample": self.queued.load(Ordering::Relaxed),
            "queued_high_water_bytes": self.high_water.load(Ordering::Relaxed),
            "full_queue_events": self.full_queue.load(Ordering::Relaxed),
        })
    }
}

/// Reader and writer run independently: bytes wait until their arrival timestamp
/// plus propagation delay. Consecutive reads do not each add a serialized sleep.
async fn delay_direction(
    mut reader: impl AsyncRead + Unpin,
    mut writer: impl AsyncWrite + Unpin,
    stats: Arc<Direction>,
) -> std::io::Result<()> {
    let (send, mut receive) = mpsc::channel::<(tokio::time::Instant, Vec<u8>)>(QUEUE_SLOTS);
    let reading_stats = stats.clone();
    let reading = async move {
        loop {
            let mut bytes = vec![0; READ_BYTES];
            let length = reader.read(&mut bytes).await?;
            if length == 0 {
                return Ok::<_, std::io::Error>(());
            }
            bytes.truncate(length);
            let arrival = tokio::time::Instant::now();
            if send.capacity() == 0 {
                reading_stats.full_queue.fetch_add(1, Ordering::Relaxed);
            }
            let queued = reading_stats
                .queued
                .fetch_add(length as u64, Ordering::Relaxed)
                + length as u64;
            reading_stats
                .high_water
                .fetch_max(queued, Ordering::Relaxed);
            send.send((arrival, bytes))
                .await
                .map_err(std::io::Error::other)?;
        }
    };
    let writing = async move {
        while let Some((arrival, bytes)) = receive.recv().await {
            tokio::time::sleep_until(arrival + ONE_WAY).await;
            writer.write_all(&bytes).await?;
            stats.bytes.fetch_add(bytes.len() as u64, Ordering::Relaxed);
            stats
                .queued
                .fetch_sub(bytes.len() as u64, Ordering::Relaxed);
        }
        writer.shutdown().await
    };
    tokio::try_join!(reading, writing).map(|_| ())
}

struct DelayedProxy {
    address: SocketAddr,
    client_to_host: Arc<Direction>,
    host_to_client: Arc<Direction>,
    connections: Arc<AtomicU64>,
    task: JoinHandle<()>,
}

impl DelayedProxy {
    async fn start(upstream: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let client_to_host = Arc::new(Direction::default());
        let host_to_client = Arc::new(Direction::default());
        let connections = Arc::new(AtomicU64::new(0));
        let inbound = client_to_host.clone();
        let outbound = host_to_client.clone();
        let counted = connections.clone();
        let task = tokio::spawn(async move {
            let mut active = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let (client, _) = accepted.unwrap();
                        client.set_nodelay(true).unwrap();
                        let server = TcpStream::connect(upstream).await.unwrap();
                        server.set_nodelay(true).unwrap();
                        counted.fetch_add(1, Ordering::Relaxed);
                        let inbound = inbound.clone();
                        let outbound = outbound.clone();
                        active.spawn(async move {
                            let (client_read, client_write) = client.into_split();
                            let (server_read, server_write) = server.into_split();
                            let _ = tokio::try_join!(
                                delay_direction(client_read, server_write, inbound),
                                delay_direction(server_read, client_write, outbound),
                            );
                        });
                    }
                    Some(result) = active.join_next(), if !active.is_empty() => {
                        result.unwrap();
                    }
                }
            }
        });
        Self {
            address,
            client_to_host,
            host_to_client,
            connections,
            task,
        }
    }

    fn sample(&self) -> serde_json::Value {
        serde_json::json!({
            "added_rtt_ms": 20,
            "one_way_delay_ms": ONE_WAY.as_millis(),
            "read_buffer_bytes": READ_BYTES,
            "queue_slots_per_direction_per_connection": QUEUE_SLOTS,
            "connections": self.connections.load(Ordering::Relaxed),
            "client_to_host": self.client_to_host.sample(),
            "host_to_client": self.host_to_client.sample(),
        })
    }
}

impl Drop for DelayedProxy {
    fn drop(&mut self) {
        // Dropping the accept owner's JoinSet aborts every connection direction.
        self.task.abort();
    }
}

struct ExpectedFile {
    length: u64,
    sha256: String,
    head_hex: String,
    tail_hex: String,
}

fn hex(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut encoded, "{byte:02x}").unwrap();
    }
    encoded
}

fn write_payload(
    path: &Path,
    length: u64,
    prefix: &[u8],
    tail: &[u8],
    padding: u8,
) -> ExpectedFile {
    let mut file = std::fs::File::create(path).unwrap();
    let mut hash = Sha256::new();
    file.write_all(prefix).unwrap();
    hash.update(prefix);
    let mut remaining = length - prefix.len() as u64 - tail.len() as u64;
    let block = vec![padding; READ_BYTES];
    while remaining > 0 {
        let length = usize::try_from(remaining.min(READ_BYTES as u64)).unwrap();
        file.write_all(&block[..length]).unwrap();
        hash.update(&block[..length]);
        remaining -= length as u64;
    }
    file.write_all(tail).unwrap();
    hash.update(tail);
    file.sync_all().unwrap();
    let mut head = prefix.to_vec();
    head.resize(96, padding);
    let mut last = vec![padding; 96 - tail.len()];
    last.extend_from_slice(tail);
    ExpectedFile {
        length,
        sha256: hex(&hash.finalize()),
        head_hex: hex(&head),
        tail_hex: hex(&last),
    }
}

type Endpoint = Arc<crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint>;

async fn client_script(endpoint: Endpoint, argv: Vec<String>) -> serde_json::Value {
    tokio::task::spawn_blocking(move || {
        let key = endpoint.process_key(OperationId::new()).unwrap();
        let spec = ProcessSpec {
            cwd: PathBuf::new(),
            program: ProcessProgram::Argv(argv),
            env: BTreeMap::new(),
            timeout_seconds: rustx_execution_protocol::Seconds::from_millis(30_000),
            pty: None,
            stdin: ProcessStdin::Closed,
            capture: true,
            output_cap: 64 * 1024,
        };
        let cutoff = Instant::now() + Duration::from_secs(30);
        let exchange = |request: ProcessRequest| loop {
            match endpoint.process_until(&request, cutoff) {
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < cutoff =>
                {
                    std::thread::sleep(Duration::from_millis(2));
                }
                reply => break reply.unwrap(),
            }
        };
        assert!(matches!(
            exchange(ProcessRequest::Register {
                key: key.clone(),
                fingerprint: spec.fingerprint(),
                spec,
            }),
            ProcessReply::Registered { .. }
        ));
        let mut request = ProcessRequest::Start { key: key.clone() };
        let snapshot = loop {
            match exchange(request) {
                ProcessReply::State {
                    state: OperationState::Settled(snapshot),
                    ..
                } => break snapshot,
                ProcessReply::State { .. } => {
                    std::thread::sleep(Duration::from_millis(5));
                    request = ProcessRequest::Query { key: key.clone() };
                }
                other => panic!("reader did not run: {other:?}"),
            }
        };
        assert!(snapshot.physical_settlement_proven);
        assert_eq!(snapshot.exit_code, Some(0));
        assert_eq!(snapshot.stderr_total.get(), 0);
        assert!(!snapshot.stdout_truncated);
        let mut cursor = 0.into();
        let mut stdout = Vec::new();
        while cursor < snapshot.final_sequence {
            let ProcessReply::Output {
                stream,
                sequence,
                delta_base64,
                capped,
                ..
            } = exchange(ProcessRequest::OutputPage {
                key: key.clone(),
                cursor,
                max_bytes: 64 * 1024,
            })
            else {
                panic!("reader output is missing");
            };
            assert_eq!(stream, ProcessStream::Stdout);
            assert!(!capped);
            stdout.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(delta_base64)
                    .unwrap(),
            );
            cursor = sequence;
        }
        assert!(matches!(
            exchange(ProcessRequest::ReleaseOutput {
                key,
                final_sequence: snapshot.final_sequence,
            }),
            ProcessReply::OutputReleased { .. }
        ));
        serde_json::from_slice(&stdout).unwrap()
    })
    .await
    .unwrap()
}

async fn client_readback(endpoint: Endpoint, marker: PathBuf) -> serde_json::Value {
    client_script(
        endpoint,
        vec![
            "/usr/bin/python3".into(),
            "-c".into(),
            READBACK_SCRIPT.into(),
            marker.display().to_string(),
            marker
                .parent()
                .unwrap()
                .join("attachment.bin")
                .display()
                .to_string(),
        ],
    )
    .await
}

struct ColdClient {
    home: tempfile::TempDir,
    _bootstrap: tempfile::TempDir,
    proxy: DelayedProxy,
    client: tokio::process::Child,
    endpoint: Endpoint,
    host_device: u64,
    client_device: u64,
}

impl ColdClient {
    async fn start(fixture: &Fixture, package: &Path) -> Self {
        let client_home = tempfile::tempdir_in("/dev/shm").expect("private tmpfs Client HOME");
        std::fs::set_permissions(client_home.path(), std::fs::Permissions::from_mode(0o700))
            .unwrap();
        let host_device = std::fs::metadata(package).unwrap().dev();
        let client_device = std::fs::metadata(client_home.path()).unwrap().dev();
        assert_ne!(
            host_device, client_device,
            "source and Client cache must be on distinct filesystems"
        );
        assert!(!client_home.path().join("rustx").exists());
        let bootstrap = tempfile::tempdir().unwrap();
        std::fs::set_permissions(bootstrap.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        fixture
            .manager
            .settle_fixture_local_machine()
            .await
            .unwrap();
        let published = fixture
            .manager
            .reserve_remote_workspace_machine(
                "127.0.0.1:0".parse().unwrap(),
                "127.0.0.1".parse().unwrap(),
                bootstrap.path().join("original"),
                None,
            )
            .await
            .unwrap();
        let crate::local_runtime::session_runtime_manager::ExecutionListener::WebSocket(listener) =
            published.listener()
        else {
            panic!("expected WSS listener");
        };
        let proxy = DelayedProxy::start(listener.local_addr().unwrap()).await;
        let mut bundle: Bootstrap =
            read_record(&mut std::fs::File::open(published.bootstrap_path()).unwrap()).unwrap();
        let BootstrapEndpoint::WebSocket { url, .. } = &mut bundle.endpoint else {
            panic!("expected pinned TLS bootstrap");
        };
        let mut address = url::Url::parse(url).unwrap();
        address.set_port(Some(proxy.address.port())).unwrap();
        *url = address.to_string();
        let binding = bootstrap.path().join("proxied");
        let mut output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&binding)
            .unwrap();
        write_record(&mut output, &bundle).unwrap();
        drop(output);
        let client = tokio::process::Command::new(
            std::env::current_exe()
                .unwrap()
                .with_file_name("rustx-execution-client"),
        )
        .arg("--binding-file")
        .arg(binding)
        .current_dir("/")
        .env_clear()
        .env("HOME", client_home.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
        fixture
            .manager
            .use_remote_workspace_machine(published.clone())
            .unwrap();
        admit_wss_pair(published).await;
        let endpoint = fixture
            .manager
            .bind_existing_session_workspace(&fixture.sessions[0].id)
            .await
            .unwrap();
        Self {
            home: client_home,
            _bootstrap: bootstrap,
            proxy,
            client,
            endpoint,
            host_device,
            client_device,
        }
    }
}

async fn calibrated_rtt(endpoint: &Endpoint) -> Vec<f64> {
    let mut rtt_ms = Vec::new();
    for _ in 0..5 {
        let measured = endpoint.clone();
        let start = Instant::now();
        tokio::task::spawn_blocking(move || {
            measured.user_skills_inquiry(
                &Request::RootIdentity,
                Instant::now() + Duration::from_secs(5),
            )
        })
        .await
        .unwrap()
        .unwrap();
        rtt_ms.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    assert!(
        rtt_ms.iter().all(|elapsed| *elapsed >= 19.0),
        "the proxy must actually add its propagation delay: {rtt_ms:?}"
    );
    rtt_ms
}

#[allow(clippy::too_many_lines)] // One authoritative cold bind includes network and physical-read evidence.
async fn cold_distinct_filesystem_wss(attachment_mib: u64, full: bool) -> serde_json::Value {
    let fixture = Fixture::with_session_count(None, 1).await;
    let host_home = fixture
        .manager
        .configuration
        .source_bindings()
        .home_directory
        .clone();
    let package = host_home.join("rustx/.agents/skills/guide");
    std::fs::create_dir_all(&package).unwrap();
    let marker_length = if full { MIB } else { 64 * 1024 };
    let attachment_length = attachment_mib * MIB;
    let marker = write_payload(
        &package.join("SKILL.md"),
        marker_length,
        GUIDE,
        b"\nWSS MARKER TAIL\n",
        b'x',
    );
    let attachment = write_payload(
        &package.join("attachment.bin"),
        attachment_length,
        b"ATTACHMENT HEAD\n",
        b"\nWSS ATTACHMENT TAIL\n",
        b'a',
    );
    let ColdClient {
        home: client_home,
        _bootstrap,
        proxy,
        mut client,
        endpoint,
        host_device,
        client_device,
    } = ColdClient::start(&fixture, &package).await;
    let payload_bytes = Arc::new(AtomicU64::new(0));
    let acknowledgments = Arc::new(AtomicU64::new(0));
    let largest = Arc::new(AtomicU64::new(0));
    let counted = payload_bytes.clone();
    let acknowledged = acknowledgments.clone();
    let maximum = largest.clone();
    endpoint.on_user_skill_chunk(move |bytes| {
        counted.fetch_add(bytes, Ordering::Relaxed);
        acknowledged.fetch_add(1, Ordering::Relaxed);
        maximum.fetch_max(bytes, Ordering::Relaxed);
    });
    let rtt_ms = calibrated_rtt(&endpoint).await;
    let copying = endpoint.clone();
    let start = Instant::now();
    let catalog = tokio::task::spawn_blocking(move || {
        crate::skills::SkillDiscovery::user(&host_home).discover_bound(&copying)
    })
    .await
    .unwrap()
    .unwrap();
    let eager_ms = start.elapsed().as_secs_f64() * 1000.0;
    assert!(eager_ms < 120_000.0);
    assert_eq!(catalog.packages.len(), 1);
    let location = PathBuf::from(catalog.packages[0].location());
    assert!(location.starts_with(client_home.path().join("rustx/.agents/skills/.rustx-sync")));
    let sent = payload_bytes.load(Ordering::Relaxed);
    let chunks = acknowledgments.load(Ordering::Relaxed);
    let raw_cap = u64::try_from(MAX_SKILL_CHUNK_BYTES).unwrap();
    assert_eq!(sent, attachment_length + marker_length);
    assert_eq!(
        chunks,
        marker_length.div_ceil(raw_cap) + attachment_length.div_ceil(raw_cap)
    );
    assert_eq!(largest.load(Ordering::Relaxed), raw_cap);
    assert_eq!(proxy.client_to_host.full_queue.load(Ordering::Relaxed), 0);
    assert_eq!(
        proxy.host_to_client.full_queue.load(Ordering::Relaxed),
        0,
        "delay queues must not become a throughput limiter"
    );
    let read_start = Instant::now();
    let readback = client_readback(endpoint, location).await;
    assert_eq!(readback.as_array().unwrap().len(), 2);
    for (actual, expected) in readback
        .as_array()
        .unwrap()
        .iter()
        .zip([&marker, &attachment])
    {
        assert_eq!(actual["size"], expected.length);
        assert_eq!(actual["device"], client_device);
        assert_ne!(actual["device"], host_device);
        assert_eq!(actual["sha256"], expected.sha256);
        assert_eq!(actual["head_hex"], expected.head_hex);
        assert_eq!(actual["tail_hex"], expected.tail_hex);
    }
    let result = serde_json::json!({
        "scenario": "cold User Skill, distinct Host filesystem and private tmpfs Client HOME, real pinned TLS/WSS, controlled loopback propagation delay",
        "profile": "debug; debug info disabled",
        "scope": "eager User capture/hash, authoritative ordered transfer and Client-visible catalog return; excludes fixture creation, process/TLS admission, RTT calibration and readback",
        "absolute_budget_ms": 120_000,
        "payload_bytes": sent,
        "attachment_bytes": attachment_length,
        "marker_bytes": marker_length,
        "outer_fixture_timeout_seconds": if full { 300 } else { 180 },
        "serialized_skill_payload_acknowledgments": chunks,
        "maximum_skill_raw_record_bytes": raw_cap,
        "wire_frame_cap_bytes": MAX_ENCODED_FRAME_BYTES,
        "wire_record_body_cap_bytes": MAX_RECORD_BYTES,
        "eager_bind_elapsed_ms": eager_ms,
        "calibration_round_trip_ms": rtt_ms,
        "host_source_device": host_device,
        "client_cache_device": client_device,
        "proxy": proxy.sample(),
        "bound_client_readback_elapsed_ms": read_start.elapsed().as_secs_f64() * 1000.0,
        "bound_client_readback": readback,
        "content": "materialized regular files, deterministic ASCII bodies with distinct headers/tails; entire files SHA-256 checked through the bound Client; warm source page cache; no transport compression or bandwidth shaping",
    });
    println!("SKILL_WSS_RTT_MEASUREMENT={result}");
    if let Some(path) = std::env::var_os("RUSTX_SKILL_WSS_MEASUREMENT_OUT") {
        std::fs::write(path, serde_json::to_vec_pretty(&result).unwrap()).unwrap();
    }
    fixture.close().await;
    let _ = client.kill().await;
    let _ = client.wait().await;
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cold_wss_distinct_filesystem_with_twenty_ms_added_rtt_is_complete() {
    Box::pin(bounded(async {
        cold_distinct_filesystem_wss(4, false).await;
    }))
    .await;
}

#[allow(clippy::too_many_lines)] // One cold acceptance proof includes complete Client manifest and serialized ACK evidence.
async fn cold_many_empty_attachments_wss(attachments: usize) -> serde_json::Value {
    let fixture = Fixture::with_session_count(None, 1).await;
    let host_home = fixture
        .manager
        .configuration
        .source_bindings()
        .home_directory
        .clone();
    let package = host_home.join("rustx/.agents/skills/guide");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(package.join("SKILL.md"), GUIDE).unwrap();
    let empty_digest = hex(&Sha256::digest(b""));
    let mut expected_manifest = format!(
        "SKILL.md\0{}\0{}\n",
        GUIDE.len(),
        hex(&Sha256::digest(GUIDE))
    );
    let mut names = (0..attachments)
        .map(|index| format!("empty-{index:04}.bin"))
        .collect::<Vec<_>>();
    names.sort();
    for name in names {
        std::fs::File::create(package.join(&name)).unwrap();
        writeln!(&mut expected_manifest, "{name}\0{}\0{empty_digest}", 0).unwrap();
    }
    let expected_digest = hex(&Sha256::digest(expected_manifest.as_bytes()));
    let ColdClient {
        home,
        _bootstrap,
        proxy,
        mut client,
        endpoint,
        host_device,
        client_device,
    } = ColdClient::start(&fixture, &package).await;
    let bytes = Arc::new(AtomicU64::new(0));
    let acknowledgments = Arc::new(AtomicU64::new(0));
    let largest = Arc::new(AtomicU64::new(0));
    let (counted, acknowledged, maximum) =
        (bytes.clone(), acknowledgments.clone(), largest.clone());
    // This observes one successful payload-record ACK, including zero-byte
    // Entries batches; it does not count local visits or individual entries.
    endpoint.on_user_skill_chunk(move |length| {
        counted.fetch_add(length, Ordering::Relaxed);
        acknowledged.fetch_add(1, Ordering::Relaxed);
        maximum.fetch_max(length, Ordering::Relaxed);
    });
    let rtt_ms = calibrated_rtt(&endpoint).await;
    let copying = endpoint.clone();
    let start = Instant::now();
    let catalog = tokio::task::spawn_blocking(move || {
        crate::skills::SkillDiscovery::user(&host_home).discover_bound(&copying)
    })
    .await
    .unwrap()
    .unwrap();
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    assert!(elapsed_ms < 120_000.0);
    assert_eq!(catalog.packages.len(), 1);
    let marker = PathBuf::from(catalog.packages[0].location());
    assert!(marker.starts_with(home.path().join("rustx/.agents/skills/.rustx-sync")));
    let ack_count = acknowledgments.load(Ordering::Relaxed);
    let maximum_acks = (attachments + 1).div_ceil(MAX_BATCH_ENTRIES);
    assert!(
        ack_count <= u64::try_from(maximum_acks).unwrap(),
        "{ack_count} serialized payload ACKs exceed the flat-entry bound {maximum_acks}"
    );
    assert!(
        ack_count > 1,
        "the fixture must cross the bounded entry count"
    );
    assert_eq!(
        bytes.load(Ordering::Relaxed),
        u64::try_from(GUIDE.len()).unwrap()
    );
    assert_eq!(
        largest.load(Ordering::Relaxed),
        u64::try_from(GUIDE.len()).unwrap()
    );
    assert_eq!(proxy.client_to_host.full_queue.load(Ordering::Relaxed), 0);
    assert_eq!(proxy.host_to_client.full_queue.load(Ordering::Relaxed), 0);
    let read_start = Instant::now();
    let readback = client_script(
        endpoint,
        vec![
            "/usr/bin/python3".into(),
            "-c".into(),
            MANIFEST_SCRIPT.into(),
            marker.parent().unwrap().display().to_string(),
        ],
    )
    .await;
    assert_eq!(readback["entries"], attachments + 1);
    assert_eq!(readback["bytes"], GUIDE.len());
    assert_eq!(readback["devices"], serde_json::json!([client_device]));
    assert_eq!(readback["manifest_sha256"], expected_digest);
    let result = serde_json::json!({
        "scenario": "cold User Skill with flat empty regular attachments, distinct Host filesystem and private tmpfs Client HOME, real pinned TLS/WSS with controlled propagation delay",
        "profile": "debug; debug info disabled",
        "scope": "eager User capture/hash, all ordered entry batches and Client-visible catalog return; excludes fixture creation, process/TLS admission, RTT calibration and full manifest readback",
        "absolute_budget_ms": 120_000,
        "empty_attachment_count": attachments,
        "file_count": attachments + 1,
        "payload_bytes": bytes.load(Ordering::Relaxed),
        "serialized_skill_payload_acknowledgments": ack_count,
        "maximum_entry_batch_records": maximum_acks,
        "entry_batch_limit": MAX_BATCH_ENTRIES,
        "maximum_skill_raw_record_bytes": largest.load(Ordering::Relaxed),
        "wire_frame_cap_bytes": MAX_ENCODED_FRAME_BYTES,
        "wire_record_body_cap_bytes": MAX_RECORD_BYTES,
        "eager_bind_elapsed_ms": elapsed_ms,
        "calibration_round_trip_ms": rtt_ms,
        "host_source_device": host_device,
        "client_cache_device": client_device,
        "proxy": proxy.sample(),
        "bound_client_readback_elapsed_ms": read_start.elapsed().as_secs_f64() * 1000.0,
        "bound_client_manifest": readback,
        "manifest_encoding": "sorted flat UTF-8 relative path, NUL, decimal size, NUL, lowercase complete-file SHA-256, LF; manifest SHA-256 compared against every expected file",
        "content": "normal GUIDE marker plus exact-count empty regular attachments; no shared cache, sparse files, compression or bandwidth shaping; source setup warms the OS page cache",
    });
    println!("SKILL_WSS_RTT_MEASUREMENT={result}");
    if let Some(path) = std::env::var_os("RUSTX_SKILL_WSS_MEASUREMENT_OUT") {
        std::fs::write(path, serde_json::to_vec_pretty(&result).unwrap()).unwrap();
    }
    fixture.close().await;
    let _ = client.kill().await;
    let _ = client.wait().await;
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cold_wss_3100_empty_attachments_at_twenty_ms_added_rtt_are_complete() {
    Box::pin(bounded(async {
        cold_many_empty_attachments_wss(3_100).await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cold_wss_entry_count_limit_publishes_every_file() {
    Box::pin(bounded(async {
        // The regular marker consumes one entry in the active package cap.
        let result = cold_many_empty_attachments_wss(MAX_PACKAGE_ENTRIES - 1).await;
        assert_eq!(
            result["bound_client_manifest"]["entries"],
            MAX_PACKAGE_ENTRIES
        );
    }))
    .await;
}

async fn assert_only_bound_skill(
    fixture: &Fixture,
    endpoint: &Endpoint,
    client_home: &Path,
    client_device: u64,
    expected_name: &str,
    contents: &[u8],
) {
    let runtime = fixture
        .manager
        .configuration_runtime(&fixture.sessions[0].id)
        .unwrap();
    let resources = runtime.runtime_resources();
    let entries = resources.capability().skills().catalog_entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, expected_name);
    let marker = PathBuf::from(&entries[0].location);
    assert!(marker.starts_with(client_home.join("rustx/.agents/skills/.rustx-sync")));
    let readback = client_script(
        endpoint.clone(),
        vec![
            "/usr/bin/python3".into(),
            "-c".into(),
            MANIFEST_SCRIPT.into(),
            marker.parent().unwrap().display().to_string(),
        ],
    )
    .await;
    let manifest = format!(
        "SKILL.md\0{}\0{}\n",
        contents.len(),
        hex(&Sha256::digest(contents))
    );
    assert_eq!(readback["entries"], 1);
    assert_eq!(readback["bytes"], contents.len());
    assert_eq!(readback["devices"], serde_json::json!([client_device]));
    assert_eq!(
        readback["manifest_sha256"],
        hex(&Sha256::digest(manifest.as_bytes()))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)] // One real bind proves whole-catalog refusal and explicit .ignore recovery.
async fn cold_wss_entry_count_overflow_names_skill_and_ignore_restores_other_skill() {
    const VALID: &[u8] =
        b"---\nname: a-valid\ndescription: Earlier valid Skill\n---\nValid instructions.\n";
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let host_home = fixture
            .manager
            .configuration
            .source_bindings()
            .home_directory
            .clone();
        let collection = host_home.join("rustx/.agents/skills");
        let valid = collection.join("a-valid");
        std::fs::create_dir_all(&valid).unwrap();
        std::fs::write(valid.join("SKILL.md"), VALID).unwrap();
        let rejected = collection.join("guide");
        std::fs::create_dir_all(&rejected).unwrap();
        std::fs::write(rejected.join("SKILL.md"), GUIDE).unwrap();
        for index in 0..MAX_PACKAGE_ENTRIES {
            std::fs::File::create(rejected.join(format!("empty-{index:05}.bin"))).unwrap();
        }
        let ColdClient {
            home,
            _bootstrap,
            proxy,
            mut client,
            endpoint,
            client_device,
            ..
        } = ColdClient::start(&fixture, &rejected).await;
        let earlier_copied = Arc::new(AtomicBool::new(false));
        let copied = earlier_copied.clone();
        endpoint.on_user_skill_transfer_ack(move |request| {
            if let Request::Entries { entries } = request {
                for entry in entries {
                    if let BatchEntry::File { data_base64, .. } = entry
                        && base64::engine::general_purpose::STANDARD
                            .decode(data_base64)
                            .is_ok_and(|bytes| bytes == VALID)
                    {
                        copied.store(true, Ordering::SeqCst);
                    }
                }
            }
        });
        let Err(failure) = fixture.load(0).await.unwrap() else {
            panic!("over-limit cold package must fail the whole bind");
        };
        let message = failure.to_string();
        assert!(message.contains("guide"), "{message}");
        assert!(
            message.contains(&rejected.join("SKILL.md").display().to_string()),
            "{message}"
        );
        assert!(
            message.contains(&MAX_PACKAGE_ENTRIES.to_string()),
            "{message}"
        );
        assert!(message.contains(".ignore"), "{message}");
        assert!(
            message.contains(&collection.join(".ignore").display().to_string()),
            "{message}"
        );
        assert!(
            earlier_copied.load(Ordering::SeqCst),
            "the alphabetically earlier package must have transferred before the later refusal"
        );
        assert!(
            fixture
                .manager
                .configuration_runtime(&fixture.sessions[0].id)
                .is_none(),
            "a failed bind must not publish a partial Skill catalog"
        );
        assert!(client.try_wait().unwrap().is_none());

        // Only the explicit author exclusion changes which packages are ready.
        std::fs::write(collection.join(".ignore"), "guide/\n").unwrap();
        fixture.load(0).await.unwrap().unwrap();
        assert!(Arc::ptr_eq(
            &endpoint,
            &fixture
                .manager
                .execution_endpoint(&fixture.sessions[0].id)
                .unwrap()
        ));
        assert!(client.try_wait().unwrap().is_none());
        assert_only_bound_skill(
            &fixture,
            &endpoint,
            home.path(),
            client_device,
            "a-valid",
            VALID,
        )
        .await;
        assert_eq!(
            std::fs::read_dir(&rejected).unwrap().count(),
            MAX_PACKAGE_ENTRIES + 1
        );
        assert_eq!(proxy.client_to_host.full_queue.load(Ordering::Relaxed), 0);
        assert_eq!(proxy.host_to_client.full_queue.load(Ordering::Relaxed), 0);
        fixture.close().await;
        let _ = client.kill().await;
        let _ = client.wait().await;
    }))
    .await;
}

enum RootOverflow {
    Entries,
    Bytes,
}

#[allow(clippy::too_many_lines)] // Both limits exercise the same real bind and author repair.
async fn root_overflow_recovers_sibling(overflow: RootOverflow) {
    const VALID: &[u8] =
        b"---\nname: a-valid\ndescription: Preserved sibling\n---\nSibling instructions.\n";
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let host_home = fixture
            .manager
            .configuration
            .source_bindings()
            .home_directory
            .clone();
        let collection = host_home.join("rustx/.agents/skills");
        std::fs::create_dir_all(&collection).unwrap();
        let root_marker = collection.join("SKILL.md");
        std::fs::write(&root_marker, GUIDE).unwrap();
        let attachment_count = match overflow {
            RootOverflow::Entries => MAX_PACKAGE_ENTRIES,
            RootOverflow::Bytes => 2050,
        };
        let large = collection.join("000-large.bin");
        if matches!(overflow, RootOverflow::Bytes) {
            std::fs::File::create(&large)
                .unwrap()
                .set_len(MAX_SKILL_BYTES + 1)
                .unwrap();
        }
        for index in 0..attachment_count {
            std::fs::File::create(collection.join(format!("empty-{index:05}.bin"))).unwrap();
        }
        let sibling = collection.join("a-valid");
        std::fs::create_dir(&sibling).unwrap();
        std::fs::write(sibling.join("SKILL.md"), VALID).unwrap();
        let ColdClient {
            home,
            _bootstrap,
            proxy,
            mut client,
            endpoint,
            client_device,
            ..
        } = ColdClient::start(&fixture, &collection).await;
        let Err(failure) = fixture.load(0).await.unwrap() else {
            panic!("the oversized collection-root package must reject the whole bind");
        };
        let message = failure.to_string();
        assert!(
            message.contains(&root_marker.display().to_string()),
            "{message}"
        );
        match overflow {
            RootOverflow::Entries => assert!(
                message.contains(&MAX_PACKAGE_ENTRIES.to_string()),
                "{message}"
            ),
            RootOverflow::Bytes => {
                assert!(message.contains(&MAX_SKILL_BYTES.to_string()), "{message}");
                assert!(message.contains("per-package payload limit"), "{message}");
            }
        }
        assert!(
            message.contains("Move SKILL.md and its attachments into a named package directory"),
            "{message}"
        );
        assert!(message.contains("then exclude that directory"), "{message}");
        assert!(
            message.contains(&collection.join(".ignore").display().to_string()),
            "{message}"
        );
        assert!(
            message.contains("or remove the oversized package"),
            "{message}"
        );
        assert!(
            fixture
                .manager
                .configuration_runtime(&fixture.sessions[0].id)
                .is_none(),
            "the failed root-package bind must not publish a partial catalog"
        );
        assert!(client.try_wait().unwrap().is_none());

        // Move the root package, leaving the independent sibling outside the ignore.
        let moved = collection.join("guide");
        std::fs::create_dir(&moved).unwrap();
        std::fs::rename(&root_marker, moved.join("SKILL.md")).unwrap();
        if matches!(overflow, RootOverflow::Bytes) {
            std::fs::rename(&large, moved.join("000-large.bin")).unwrap();
        }
        for index in 0..attachment_count {
            let name = format!("empty-{index:05}.bin");
            std::fs::rename(collection.join(&name), moved.join(name)).unwrap();
        }
        std::fs::write(collection.join(".ignore"), "guide/\n").unwrap();
        assert!(!root_marker.exists());
        assert_eq!(
            std::fs::read_dir(&moved).unwrap().count(),
            attachment_count + 1 + usize::from(matches!(overflow, RootOverflow::Bytes))
        );
        assert_eq!(std::fs::read(sibling.join("SKILL.md")).unwrap(), VALID);
        fixture.load(0).await.unwrap().unwrap();
        assert!(Arc::ptr_eq(
            &endpoint,
            &fixture
                .manager
                .execution_endpoint(&fixture.sessions[0].id)
                .unwrap()
        ));
        assert!(client.try_wait().unwrap().is_none());
        assert_only_bound_skill(
            &fixture,
            &endpoint,
            home.path(),
            client_device,
            "a-valid",
            VALID,
        )
        .await;
        assert_eq!(proxy.client_to_host.full_queue.load(Ordering::Relaxed), 0);
        assert_eq!(proxy.host_to_client.full_queue.load(Ordering::Relaxed), 0);
        fixture.close().await;
        let _ = client.kill().await;
        let _ = client.wait().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cold_wss_root_entry_overflow_requires_named_move_and_ignore_recovers_sibling() {
    root_overflow_recovers_sibling(RootOverflow::Entries).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cold_wss_root_byte_overflow_requires_named_move_and_ignore_recovers_sibling() {
    root_overflow_recovers_sibling(RootOverflow::Bytes).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)] // One real WSS proof attributes routing and complete integrity to all three boundary files.
async fn cold_wss_entry_batch_byte_boundary_is_inclusive_and_complete() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let host_home = fixture
            .manager
            .configuration
            .source_bindings()
            .home_directory
            .clone();
        let package = host_home.join("rustx/.agents/skills/guide");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("SKILL.md"), GUIDE).unwrap();
        let limit = u64::try_from(MAX_BATCH_BYTES).unwrap();
        let mut expected_manifest = format!(
            "SKILL.md\0{}\0{}\n",
            GUIDE.len(),
            hex(&Sha256::digest(GUIDE))
        );
        let mut total = u64::try_from(GUIDE.len()).unwrap();
        for (name, length, padding) in [
            ("a-below.bin", limit - 1, b'a'),
            ("b-at.bin", limit, b'b'),
            ("c-above.bin", limit + 1, b'c'),
        ] {
            let expected = write_payload(
                &package.join(name),
                length,
                b"BOUNDARY HEAD\n",
                b"\nBOUNDARY TAIL\n",
                padding,
            );
            writeln!(
                &mut expected_manifest,
                "{name}\0{length}\0{}",
                expected.sha256
            )
            .unwrap();
            total += length;
        }
        let expected_digest = hex(&Sha256::digest(expected_manifest.as_bytes()));
        let ColdClient {
            home,
            _bootstrap,
            proxy,
            mut client,
            endpoint,
            client_device,
            ..
        } = ColdClient::start(&fixture, &package).await;
        let roles = Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed = roles.clone();
        endpoint.on_user_skill_transfer_ack(move |request| {
            let role = match request {
                Request::Entries { entries } => {
                    let paths = entries
                        .iter()
                        .map(|entry| {
                            let BatchEntry::File { path, .. } = entry else {
                                panic!("the flat boundary fixture has only regular files");
                            };
                            path.display().to_string()
                        })
                        .collect::<Vec<_>>();
                    format!("entries:{}", paths.join(","))
                }
                Request::BeginFile { path, length, .. } => {
                    format!("begin:{}:{}", path.display(), length.get())
                }
                Request::Chunk { offset, .. } => format!("chunk:{}", offset.get()),
                Request::EndFile => "end".into(),
                _ => panic!("only acknowledged entry and streamed-file requests are observed"),
            };
            observed.lock().unwrap().push(role);
        });
        let _ = calibrated_rtt(&endpoint).await;
        let copying = endpoint.clone();
        let catalog = tokio::task::spawn_blocking(move || {
            crate::skills::SkillDiscovery::user(&host_home).discover_bound(&copying)
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(catalog.packages.len(), 1);
        let marker = PathBuf::from(catalog.packages[0].location());
        assert!(marker.starts_with(home.path().join("rustx/.agents/skills/.rustx-sync")));
        assert_eq!(
            *roles.lock().unwrap(),
            vec![
                "entries:SKILL.md".to_owned(),
                "entries:a-below.bin".to_owned(),
                "entries:b-at.bin".to_owned(),
                format!("begin:c-above.bin:{}", limit + 1),
                "chunk:0".to_owned(),
                format!("chunk:{MAX_SKILL_CHUNK_BYTES}"),
                "end".to_owned(),
            ]
        );
        let readback = client_script(
            endpoint,
            vec![
                "/usr/bin/python3".into(),
                "-c".into(),
                MANIFEST_SCRIPT.into(),
                marker.parent().unwrap().display().to_string(),
            ],
        )
        .await;
        assert_eq!(readback["entries"], 4);
        assert_eq!(readback["bytes"], total);
        assert_eq!(readback["devices"], serde_json::json!([client_device]));
        assert_eq!(readback["manifest_sha256"], expected_digest);
        assert_eq!(proxy.client_to_host.full_queue.load(Ordering::Relaxed), 0);
        assert_eq!(proxy.host_to_client.full_queue.load(Ordering::Relaxed), 0);
        fixture.close().await;
        let _ = client.kill().await;
        let _ = client.wait().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in 400 MiB attachment plus marker cold WSS transfer; set RUSTX_SKILL_WSS_MEASUREMENT_OUT to retain JSON"]
async fn measure_400_mib_cold_wss_distinct_filesystem_at_twenty_ms_added_rtt() {
    // This outer hang guard includes fixture materialization and readback;
    // the production eager bind still has its unchanged 120-second deadline.
    tokio::time::timeout(
        Duration::from_secs(300),
        Box::pin(cold_distinct_filesystem_wss(400, true)),
    )
    .await
    .expect("full WSS fixture must finish setup, bind and verification");
}
