use super::{Fixture, bounded};
use std::collections::BTreeMap;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustx_execution_protocol::skills::{
    COLLECTION_PROOF_DIRECTORY, COLLECTION_PROOF_PUBLICATION, Reply, Request,
};
use sha2::{Digest as _, Sha256};

const GUIDE: &str = "---\nname: guide\ndescription: Shared guide\n---\nShared instructions.\n";
const TIPS: &str = "---\nname: tips\ndescription: Standalone tips\n---\nStandalone instructions.\n";

fn home(fixture: &Fixture) -> PathBuf {
    fixture
        .manager
        .configuration
        .source_bindings()
        .home_directory
        .clone()
}

fn write_guide(home: &Path) -> PathBuf {
    let package = home.join("rustx/.agents/skills/guide");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(package.join("SKILL.md"), GUIDE).unwrap();
    package
}

fn launcher(mount: &Path, bindings: &str) -> PathBuf {
    let binary = std::env::current_exe()
        .unwrap()
        .with_file_name("rustx-execution-client");
    std::os::unix::fs::symlink(binary, mount.join("client-real")).unwrap();
    let path = mount.join("client");
    let script = format!(
        r#"#!/bin/sh
set -eu
bin=${{0%/*}}
unset RUSTX_CLIENT_DOMAIN_STAGING
exec /usr/bin/bwrap --die-with-parent --ro-bind / / {bindings} --dev /dev -- "$bin/client-real" "$@"
"#
    );
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn catalog_paths(fixture: &Fixture) -> BTreeMap<String, PathBuf> {
    let runtime = fixture
        .manager
        .configuration_runtime(&fixture.sessions[0].id)
        .unwrap();
    let resources = runtime.runtime_resources();
    resources
        .capability()
        .skills()
        .catalog_entries()
        .iter()
        .map(|entry| (entry.name.clone(), PathBuf::from(&entry.location)))
        .collect()
}

async fn inquiry(fixture: &Fixture, request: Request) -> Reply {
    let endpoint = fixture
        .manager
        .execution_endpoint(&fixture.sessions[0].id)
        .unwrap();
    tokio::task::spawn_blocking(move || {
        endpoint.user_skills_inquiry(&request, Instant::now() + Duration::from_secs(15))
    })
    .await
    .unwrap()
    .unwrap()
}

struct ReadOnlyDirectory {
    path: PathBuf,
    original: std::fs::Permissions,
}

impl ReadOnlyDirectory {
    fn new(path: &Path) -> Self {
        let original = std::fs::metadata(path).unwrap().permissions();
        let guard = Self {
            path: path.to_path_buf(),
            original,
        };
        let readonly = std::fs::Permissions::from_mode(guard.original.mode() & !0o222);
        std::fs::set_permissions(path, readonly).unwrap();

        // Verify the Host actually lacks write access; the Client additionally
        // sees a kernel read-only bind mount of the same directory.
        let probe = path.join(".fixture-write-check");
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
        {
            Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied),
            Ok(file) => {
                drop(file);
                std::fs::remove_file(probe).unwrap();
                panic!("fixture directory is writable despite read-only permissions");
            }
        }
        guard
    }
}

impl Drop for ReadOnlyDirectory {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.path, self.original.clone());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn linked_user_package_marker_is_diagnosed_without_a_bind_retry_loop() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let home = home(&fixture);
        let package = write_guide(&home);
        let instructions = home.join("instructions.md");
        std::fs::rename(package.join("SKILL.md"), &instructions).unwrap();
        std::os::unix::fs::symlink(&instructions, package.join("SKILL.md")).unwrap();
        let mut client = fixture.start_execution(0).await;
        tokio::time::timeout(Duration::from_secs(5), fixture.load(0))
            .await
            .expect("nonregular marker must not consume the bind deadline")
            .unwrap()
            .unwrap();
        assert!(catalog_paths(&fixture).is_empty());
        let runtime = fixture
            .manager
            .configuration_runtime(&fixture.sessions[0].id)
            .unwrap();
        assert!(
            runtime
                .runtime_resources()
                .capability()
                .skills()
                .diagnostics()
                .iter()
                .any(|diagnostic| matches!(
                    diagnostic,
                    crate::skills::SkillDiagnostic::PackageInvalid { .. }
                ))
        );
        assert!(!package.parent().unwrap().join(".rustx-sync").exists());
        fixture.close().await;
        let _ = client.kill().await;
        let _ = client.wait().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rejected_user_marker_alias_keeps_the_real_skill_in_both_sort_orders() {
    Box::pin(bounded(async {
        for linked_name in ["aaa-linked", "zzz-linked"] {
            let fixture = Fixture::with_session_count(None, 1).await;
            let home = home(&fixture);
            let package = write_guide(&home);
            let linked = package.parent().unwrap().join(linked_name);
            std::fs::create_dir(&linked).unwrap();
            std::os::unix::fs::symlink(package.join("SKILL.md"), linked.join("SKILL.md")).unwrap();
            let mut client = fixture.start_execution(0).await;
            fixture.load(0).await.unwrap().unwrap();
            let paths = catalog_paths(&fixture);
            assert_eq!(paths.len(), 1, "{linked_name}");
            assert_eq!(paths.get("guide"), Some(&package.join("SKILL.md")));
            let runtime = fixture
                .manager
                .configuration_runtime(&fixture.sessions[0].id)
                .unwrap();
            let resources = runtime.runtime_resources();
            let invalid: Vec<_> = resources
                .capability()
                .skills()
                .diagnostics()
                .iter()
                .filter_map(|diagnostic| {
                    if let crate::skills::SkillDiagnostic::PackageInvalid { package, .. } =
                        diagnostic
                    {
                        Some(package)
                    } else {
                        None
                    }
                })
                .collect();
            assert_eq!(invalid.len(), 1, "{linked_name}");
            assert!(invalid[0].ends_with(&format!("{linked_name}/SKILL.md")));
            fixture.close().await;
            let _ = client.kill().await;
            let _ = client.wait().await;
        }
    }))
    .await;
}

async fn assert_readonly_shared_root(product_readonly: bool) {
    let fixture = Fixture::with_session_count(None, 1).await;
    let home = home(&fixture);
    let product = home.join("rustx");
    let package = write_guide(&home);
    let collection = package.parent().unwrap().to_path_buf();

    if !product_readonly {
        let probe = product.join(".fixture-root-writable");
        std::fs::write(&probe, b"writable").unwrap();
        std::fs::remove_file(probe).unwrap();
    }
    let _collection_mode = ReadOnlyDirectory::new(&collection);
    let _product_mode = product_readonly.then(|| ReadOnlyDirectory::new(&product));
    let root_binding = if product_readonly {
        "--ro-bind"
    } else {
        "--bind"
    };
    let bindings = format!(
        "{root_binding} \"$HOME/rustx\" \"$HOME/rustx\" --ro-bind \"$HOME/rustx/.agents/skills\" \"$HOME/rustx/.agents/skills\""
    );
    let mount = tempfile::tempdir().unwrap();
    let launcher = launcher(mount.path(), &bindings);
    let mut client = fixture.start_execution_via(0, Some(&launcher)).await;
    fixture.load(0).await.unwrap().unwrap();

    let paths = catalog_paths(&fixture);
    assert_eq!(paths.get("guide"), Some(&package.join("SKILL.md")));
    assert!(!collection.join(".rustx-sync").exists());
    assert!(!collection.join(".rustx-sync-lock").exists());
    assert!(!collection.join(COLLECTION_PROOF_PUBLICATION).exists());
    assert!(!collection.join(COLLECTION_PROOF_DIRECTORY).exists());
    let expected = rustx_execution_protocol::save::Sha256Hex::from_digest(
        Sha256::digest(GUIDE.as_bytes()).into(),
    );
    assert_eq!(
        inquiry(
            &fixture,
            Request::Digest {
                package: PathBuf::from("guide")
            }
        )
        .await,
        Reply::Digest {
            digest: Some(expected)
        },
    );
    if std::env::var_os("RUSTX_PAIRED_RELEASE_PROOF").is_some_and(|value| value == "1") {
        let storage = tempfile::tempdir().unwrap();
        let tools = super::paired_release::NativeTools::new(&fixture, storage.path()).await;
        assert_eq!(tools.read(&package.join("SKILL.md")).await, GUIDE);
    }
    assert_eq!(
        std::fs::read_to_string(package.join("SKILL.md")).unwrap(),
        GUIDE
    );
    fixture.close().await;
    let _ = client.kill().await;
    let _ = client.wait().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real Client mount proof; run test-support/prove_execution_mount_view.sh"]
async fn readonly_shared_collection_and_product_root_are_admitted() {
    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        assert_readonly_shared_root(false).await;
        assert_readonly_shared_root(true).await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real Client mount proof; run test-support/prove_execution_mount_view.sh"]
async fn extra_collection_proof_binds_read_only_client_without_flagged_rename() {
    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let home = home(&fixture);
        let collection = home.join("rustx/.agents/skills");
        let physical = tempfile::tempdir_in("/dev/shm").unwrap();
        std::fs::create_dir_all(collection.parent().unwrap()).unwrap();
        if collection.is_dir() {
            std::fs::remove_dir(&collection).unwrap();
        }
        std::os::unix::fs::symlink(physical.path(), &collection).unwrap();
        assert_ne!(
            std::fs::metadata(home.join("rustx")).unwrap().dev(),
            std::fs::metadata(&collection).unwrap().dev()
        );
        let package = write_guide(&home);
        std::fs::write(package.join("reference.md"), "Shared attachment\n").unwrap();
        let mount = tempfile::tempdir().unwrap();
        let binary = std::env::current_exe().unwrap().with_file_name("rustx-execution-client");
        std::os::unix::fs::symlink(binary, mount.path().join("client-real")).unwrap();
        std::os::unix::fs::symlink(physical.path(), mount.path().join("physical")).unwrap();
        let launch = mount.path().join("client");
        let script = format!(r#"#!/bin/sh
set -eu
bin=${{0%/*}}
unset RUSTX_CLIENT_DOMAIN_STAGING
exec /usr/bin/bwrap --die-with-parent --ro-bind / / --dev /dev --ro-bind "$bin/physical" '{}' -- /bin/sh -c 'test ! -w "$HOME/rustx/.agents/skills"; exec "$@"' skill-proof "$bin/client-real" "$@"
"#, physical.path().display());
        std::fs::write(&launch, script).unwrap();
        std::fs::set_permissions(&launch, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut client = fixture.start_execution_via(0, Some(&launch)).await;
        fixture.manager.execution_endpoint(&fixture.sessions[0].id).unwrap().verify_remote_skill_collection();
        fixture.load(0).await.unwrap().unwrap();
        let paths = catalog_paths(&fixture);
        assert_eq!(paths.get("guide"), Some(&physical.path().join("guide/SKILL.md")));
        assert!(physical.path().join(COLLECTION_PROOF_PUBLICATION).is_file());
        assert!(!physical.path().join(".rustx-sync").exists());
        assert!(!physical.path().join(".rustx-sync-lock").exists());
        fixture.close().await;
        let _ = client.kill().await;
        let _ = client.wait().await;
    })).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real Client mount proof; run test-support/prove_execution_mount_view.sh"]
async fn client_attachment_mount_requires_copy_even_when_package_and_marker_are_shared() {
    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let package = write_guide(&home(&fixture));
        let collection = package.parent().unwrap();
        let attachment = Path::new("reference files/notes.md");
        std::fs::create_dir(package.join(attachment.parent().unwrap())).unwrap();
        std::fs::write(package.join(attachment), "Host attachment").unwrap();
        let mount = tempfile::tempdir().unwrap();
        std::fs::create_dir(mount.path().join("isolated")).unwrap();
        let launch = launcher(
            mount.path(),
            r#"--bind "$HOME/rustx/.agents/skills" "$HOME/rustx/.agents/skills" --ro-bind "$bin/isolated" "$HOME/rustx/.agents/skills/guide/reference files""#,
        );
        let mut client = fixture.start_execution_via(0, Some(&launch)).await;
        fixture.load(0).await.unwrap().unwrap();
        let paths = catalog_paths(&fixture);
        let location = paths.get("guide").unwrap();
        assert!(location.starts_with(collection.join(".rustx-sync")));
        let published_attachment = location.parent().unwrap().join(attachment);
        assert_eq!(
            std::fs::read_to_string(&published_attachment).unwrap(),
            "Host attachment"
        );
        if std::env::var_os("RUSTX_PAIRED_RELEASE_PROOF").is_some_and(|value| value == "1") {
            let storage = tempfile::tempdir().unwrap();
            let tools = super::paired_release::NativeTools::new(&fixture, storage.path()).await;
            assert_eq!(tools.read(&published_attachment).await, "Host attachment");
        }
        fixture.close().await;
        let _ = client.kill().await;
        let _ = client.wait().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real Client bind proof; run test-support/prove_execution_mount_view.sh"]
async fn standalone_skill_does_not_force_a_shared_package_copy() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let home = home(&fixture);
        let package = write_guide(&home);
        let collection = package.parent().unwrap();
        std::fs::write(collection.join("tips.md"), TIPS).unwrap();
        std::fs::write(package.join("attachment.txt"), "ordinary attachment").unwrap();
        std::os::unix::fs::symlink("attachment.txt", package.join("linked.txt")).unwrap();

        let mut client = fixture.start_execution(0).await;
        fixture.load(0).await.unwrap().unwrap();
        let paths = catalog_paths(&fixture);
        assert_eq!(paths.get("guide"), Some(&package.join("SKILL.md")));
        assert_eq!(paths.get("tips"), Some(&collection.join("tips.md")));
        assert!(!collection.join(".rustx-sync").exists());
        assert!(!collection.join(".rustx-sync-lock").exists());
        assert_eq!(
            std::fs::read_link(package.join("linked.txt")).unwrap(),
            Path::new("attachment.txt")
        );
        assert_eq!(
            std::fs::read_to_string(package.join("linked.txt")).unwrap(),
            "ordinary attachment"
        );
        fixture.close().await;
        let _ = client.kill().await;
        let _ = client.wait().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real Client mount proof; run test-support/prove_execution_mount_view.sh"]
async fn empty_host_catalog_ignores_a_dangling_client_collection() {
    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let home = home(&fixture);
        let host_collection = home.join("rustx/.agents/skills");
        if host_collection.exists() {
            std::fs::remove_dir(&host_collection).unwrap();
        }
        std::fs::write(
            fixture.workspaces[0].join("still-live.txt"),
            "Client is live\n",
        )
        .unwrap();

        let physical = tempfile::Builder::new()
            .prefix("rustx-empty-client-")
            .tempdir_in("/dev/shm")
            .unwrap();
        assert_ne!(
            std::fs::metadata(&home).unwrap().dev(),
            std::fs::metadata(physical.path()).unwrap().dev()
        );
        let agents = physical.path().join("rustx/.agents");
        std::fs::create_dir_all(&agents).unwrap();
        let dangling = agents.join("skills");
        std::os::unix::fs::symlink("unmounted-collection", &dangling).unwrap();
        let before = std::fs::symlink_metadata(&dangling).unwrap();
        let mount = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(physical.path(), mount.path().join("client-home")).unwrap();
        let launcher = launcher(mount.path(), "--bind \"$bin/client-home\" \"$HOME\"");

        let mut client = fixture.start_execution_via(0, Some(&launcher)).await;
        fixture.load(0).await.unwrap().unwrap();
        assert!(catalog_paths(&fixture).is_empty());
        assert!(matches!(
            inquiry(&fixture, Request::Root { probe: None }).await,
            Reply::Root { .. }
        ));
        let endpoint = fixture
            .manager
            .execution_endpoint(&fixture.sessions[0].id)
            .unwrap();
        let (_, page) = tokio::task::spawn_blocking(move || {
            endpoint.read_lines(Path::new("still-live.txt"), 1, None, None)
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(page.text, "Client is live\n");
        let after = std::fs::symlink_metadata(&dangling).unwrap();
        assert_eq!((before.dev(), before.ino()), (after.dev(), after.ino()));
        assert_eq!(
            std::fs::read_link(&dangling).unwrap(),
            Path::new("unmounted-collection")
        );
        assert!(!agents.join("unmounted-collection").exists());
        assert!(!host_collection.exists());
        fixture.close().await;
        let _ = client.kill().await;
        let _ = client.wait().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn linked_attachments_are_native_when_shared_and_explicitly_rejected_on_cold_copy() {
    Box::pin(bounded(async {
        for shared in [true, false] {
            let fixture = Fixture::with_session_count(None, 1).await;
            let home = home(&fixture);
            let package = write_guide(&home);
            std::fs::write(package.join("reference.txt"), "complete attachment").unwrap();
            std::fs::create_dir(package.join("nested")).unwrap();
            std::os::unix::fs::symlink("../reference.txt", package.join("nested/link.txt"))
                .unwrap();
            let client_home = tempfile::tempdir().unwrap();
            let mut client = if shared {
                fixture.start_execution(0).await
            } else {
                super::skill_root_identity::start_client_with_separate_home(
                    &fixture,
                    client_home.path(),
                )
                .await
            };
            let endpoint = fixture
                .manager
                .execution_endpoint(&fixture.sessions[0].id)
                .unwrap();
            let discover = || {
                let endpoint = endpoint.clone();
                let home = home.clone();
                tokio::task::spawn_blocking(move || {
                    crate::skills::SkillDiscovery::user(&home).discover_bound(&endpoint)
                })
            };
            if shared {
                fixture.load(0).await.unwrap().unwrap();
                assert_eq!(
                    catalog_paths(&fixture).get("guide"),
                    Some(&package.join("SKILL.md"))
                );
                assert_eq!(
                    std::fs::read_to_string(package.join("nested/link.txt")).unwrap(),
                    "complete attachment"
                );
                assert!(!package.parent().unwrap().join(".rustx-sync").exists());
            } else {
                let error = discover().await.unwrap().err().unwrap();
                assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
                assert!(error.to_string().contains("nested/link.txt"));
                assert!(error.to_string().contains(".ignore"));
                std::fs::remove_file(package.join("nested/link.txt")).unwrap();
                let copied = discover().await.unwrap().unwrap();
                let cached = Path::new(copied.packages[0].location()).parent().unwrap();
                assert_eq!(
                    std::fs::read_to_string(cached.join("reference.txt")).unwrap(),
                    "complete attachment"
                );
                std::os::unix::fs::symlink("../reference.txt", package.join("nested/link.txt"))
                    .unwrap();
                let hit = discover().await.unwrap().unwrap();
                assert_eq!(hit.packages[0].location(), copied.packages[0].location());
                assert!(!cached.join("nested/link.txt").exists());
                fixture.load(0).await.unwrap().unwrap();
                assert_eq!(
                    catalog_paths(&fixture).get("guide"),
                    Some(&PathBuf::from(hit.packages[0].location()))
                );
            }
            fixture.close().await;
            let _ = client.kill().await;
            let _ = client.wait().await;
            assert_eq!(
                std::fs::read_to_string(package.join("reference.txt")).unwrap(),
                "complete attachment"
            );
        }
    }))
    .await;
}

async fn start_wss_client(fixture: &Fixture, bootstrap: &Path) -> tokio::process::Child {
    fixture
        .manager
        .settle_fixture_local_machine()
        .await
        .unwrap();
    let endpoint = fixture
        .manager
        .reserve_remote_workspace_machine(
            "127.0.0.1:0".parse().unwrap(),
            "127.0.0.1".parse().unwrap(),
            bootstrap.to_owned(),
            None,
        )
        .await
        .unwrap();
    let binary = std::env::current_exe()
        .unwrap()
        .with_file_name("rustx-execution-client");
    let child = tokio::process::Command::new(binary)
        .arg("--binding-file")
        .arg(endpoint.bootstrap_path())
        .current_dir("/")
        .env_clear()
        .env("HOME", home(fixture))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    fixture
        .manager
        .use_remote_workspace_machine(endpoint.clone())
        .unwrap();
    admit_wss_pair(endpoint).await;
    fixture
        .manager
        .bind_existing_session_workspace(&fixture.sessions[0].id)
        .await
        .unwrap();
    child
}

pub(super) async fn admit_wss_pair(
    endpoint: std::sync::Arc<crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint>,
) {
    use crate::local_runtime::session_runtime_manager::{EndpointAdmission, ExecutionListener};
    let ExecutionListener::WebSocket(listener) = endpoint.listener() else {
        panic!("WSS endpoint expected")
    };
    let listener = listener.try_clone().unwrap();
    listener.set_nonblocking(true).unwrap();
    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
    let cutoff = Instant::now() + rustx_execution_protocol::transport::LOCAL_HANDSHAKE_TIMEOUT;
    loop {
        let (stream, _) = listener.accept().await.unwrap();
        let endpoint = endpoint.clone();
        let admission = tokio::task::spawn_blocking(move || {
            endpoint.admit_websocket_stream_deadline(stream.into_std().unwrap(), cutoff)
        })
        .await
        .unwrap()
        .unwrap();
        match admission {
            EndpointAdmission::Live => return,
            EndpointAdmission::Pending => {}
            other @ EndpointAdmission::Rejected(_) => panic!("WSS admission refused: {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wss_sharing_requires_a_strong_probe_and_readonly_roots_fail_usefully() {
    if nix::unistd::geteuid().is_root() {
        return;
    }
    Box::pin(bounded(async {
        for readonly in [false, true] {
            let fixture = Fixture::with_session_count(None, 1).await;
            let home = home(&fixture);
            let package = write_guide(&home);
            let collection = package.parent().unwrap();
            // Both processes see the same lexical paths and kernel here.
            // Those facts must still not authorize the WSS skip path.
            let _collection_guard = readonly.then(|| ReadOnlyDirectory::new(collection));
            let _root_guard = readonly.then(|| ReadOnlyDirectory::new(&home.join("rustx")));
            let bootstrap = tempfile::tempdir().unwrap();
            std::fs::set_permissions(bootstrap.path(), std::fs::Permissions::from_mode(0o700))
                .unwrap();
            let mut client =
                start_wss_client(&fixture, &bootstrap.path().join("connection.json")).await;
            let endpoint = fixture
                .manager
                .execution_endpoint(&fixture.sessions[0].id)
                .unwrap();
            let captured = tokio::task::spawn_blocking(move || {
                crate::skills::SkillDiscovery::user(&home).discover_bound(&endpoint)
            })
            .await
            .unwrap();
            if readonly {
                let error = captured.err().unwrap();
                assert!(
                    error.to_string().contains("writable Client cache"),
                    "{error}"
                );
                assert!(
                    error.to_string().contains("read-only WSS User root"),
                    "{error}"
                );
            } else {
                assert_eq!(
                    Path::new(captured.unwrap().packages[0].location()),
                    package.join("SKILL.md")
                );
            }
            assert!(!collection.join(".rustx-sync").exists());
            fixture.close().await;
            let _ = client.kill().await;
            let _ = client.wait().await;
        }
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in real Client bind timing; set RUSTX_SKILL_BIND_MEASUREMENT_OUT to retain JSON"]
async fn measure_real_client_eager_cold_and_hit_readiness() {
    use std::sync::atomic::{AtomicU64, Ordering};
    Box::pin(bounded(async {
        const MIB: usize = 1024 * 1024;
        let mut samples = Vec::new();
        for run in 1..=3 {
            let fixture = Fixture::with_session_count(None, 1).await;
            let home = home(&fixture);
            let package = write_guide(&home);
            let mut marker = GUIDE.as_bytes().to_vec();
            marker.resize(MIB, b'x');
            std::fs::write(package.join("SKILL.md"), &marker).unwrap();
            std::fs::create_dir(package.join("assets")).unwrap();
            for index in 0..8 { std::fs::write(package.join(format!("assets/{index}.bin")), vec![b'a'; MIB]).unwrap(); }
            let client_home = tempfile::tempdir().unwrap();
            let mut client = super::skill_root_identity::start_client_with_separate_home(&fixture, client_home.path()).await;
            let endpoint = fixture.manager.execution_endpoint(&fixture.sessions[0].id).unwrap();
            let transferred = std::sync::Arc::new(AtomicU64::new(0));
            let counted = transferred.clone();
            endpoint.on_user_skill_chunk(move |bytes| { counted.fetch_add(bytes, Ordering::SeqCst); });
            for phase in ["cold", "hit"] {
                let endpoint = endpoint.clone();
                let home = home.clone();
                let before_bytes = transferred.load(Ordering::SeqCst);
                let start = Instant::now();
                let catalog = tokio::task::spawn_blocking(move || crate::skills::SkillDiscovery::user(&home).discover_bound(&endpoint))
                    .await.unwrap().unwrap();
                let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                let bytes = transferred.load(Ordering::SeqCst) - before_bytes;
                assert_eq!(catalog.packages.len(), 1);
                let marker = Path::new(catalog.packages[0].location());
                assert!(marker.starts_with(client_home.path()));
                assert_eq!(std::fs::metadata(marker).unwrap().len(), MIB as u64);
                assert_eq!(std::fs::metadata(marker.parent().unwrap().join("assets/7.bin")).unwrap().len(), MIB as u64);
                assert_eq!(bytes, if phase == "cold" { 9 * MIB as u64 } else { 0 });
                samples.push(serde_json::json!({ "run": run, "phase": phase, "elapsed_ms": elapsed_ms, "transferred_bytes": bytes }));
            }
            fixture.close().await;
            let _ = client.kill().await;
            let _ = client.wait().await;
        }
        let result = serde_json::json!({ "scenario": "one User package, 1 MiB SKILL.md and eight 1 MiB regular attachments; fresh separate Client HOME for each pair; warm OS page cache; admitted Unix Client", "scope": "eager User discovery, marker hashing/revalidation, transfer or retain and Client-visible catalog return after Client admission; excludes artifact preparation, process startup and other Session configuration; no fingerprint wait", "profile": "debug, debug info disabled", "absolute_budget_ms": 120_000, "samples": samples });
        println!("SKILL_BIND_MEASUREMENT={result}");
        if let Some(path) = std::env::var_os("RUSTX_SKILL_BIND_MEASUREMENT_OUT") { std::fs::write(path, serde_json::to_vec_pretty(&result).unwrap()).unwrap(); }
    })).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workspace_refresh_checks_plain_markers_ignores_and_retargeted_links() {
    use crate::skills::{SkillDiscovery, SkillDiscoveryConfig};

    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let root = fixture.workspaces[0].join(".agents/skills");
        let guide = root.join("guide");
        std::fs::create_dir_all(&guide).unwrap();
        let marker = guide.join("SKILL.md");
        let tips = root.join("tips.md");
        std::fs::write(&marker, GUIDE).unwrap();
        std::fs::write(&tips, TIPS).unwrap();
        let mut client = fixture.start_execution(0).await;
        let endpoint = fixture
            .manager
            .execution_endpoint(&fixture.sessions[0].id)
            .unwrap();
        tokio::task::spawn_blocking(move || {
            let discovery = SkillDiscovery::with_config(SkillDiscoveryConfig::workspace_root(root));
            let cold = discovery.discover_bound(&endpoint).unwrap();
            let warm = discovery.verify_bound(&endpoint).unwrap();
            assert_eq!(cold.packages.len(), 2);
            assert_eq!(warm, cold);
            for (first, second) in cold.packages.iter().zip(&warm.packages) {
                assert!(std::ptr::eq(first.metadata(), second.metadata()));
            }

            std::fs::write(&tips, TIPS.replace("Standalone", "Edited")).unwrap();
            let changed = discovery.verify_bound(&endpoint).unwrap();
            assert_eq!(changed.packages[1].description(), "Edited tips");
            assert!(std::ptr::eq(
                cold.packages[0].metadata(),
                changed.packages[0].metadata()
            ));
            assert_ne!(changed.revision(), cold.revision());

            let ignore = guide.join(".fdignore");
            std::fs::write(&ignore, "SKILL.md\n").unwrap();
            let hidden = discovery.verify_bound(&endpoint).unwrap();
            assert_eq!(hidden.packages, changed.packages[1..]);
            std::fs::remove_file(&ignore).unwrap();
            assert_eq!(
                discovery.verify_bound(&endpoint).unwrap().packages,
                changed.packages
            );

            let target = guide.join("other");
            std::fs::write(&target, GUIDE.replace("Shared", "Linked")).unwrap();
            std::fs::remove_file(&marker).unwrap();
            std::os::unix::fs::symlink("other", &marker).unwrap();
            let linked = discovery.verify_bound(&endpoint).unwrap();
            assert_eq!(linked.packages[0].description(), "Linked guide");
            std::fs::remove_file(&target).unwrap();
            assert_eq!(
                discovery.verify_bound(&endpoint).unwrap().packages,
                hidden.packages
            );
            std::fs::write(&target, "malformed").unwrap();
            let invalid = discovery.verify_bound(&endpoint).unwrap();
            assert_eq!(invalid.packages, hidden.packages);
            assert_eq!(invalid.invalid.len(), 1);
        })
        .await
        .unwrap();
        fixture.close().await;
        let _ = client.kill().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workspace_capture_rejects_a_marker_replaced_after_a_cache_hit() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let workspace = fixture.workspaces[0].clone();
        let guide = workspace.join(".agents/skills/guide");
        std::fs::create_dir_all(&guide).unwrap();
        std::fs::write(guide.join("SKILL.md"), GUIDE).unwrap();
        let mut client = fixture.start_execution(0).await;
        let endpoint = fixture
            .manager
            .execution_endpoint(&fixture.sessions[0].id)
            .unwrap();
        let manager = fixture.manager.clone();
        tokio::task::spawn_blocking(move || {
            let input = crate::local_runtime::configuration::SessionConfigInput::new(workspace);
            let capture = || {
                manager
                    .configuration
                    .capture_session_application(&input, &manager.credentials, Some(&endpoint))
                    .unwrap()
            };
            assert!(capture().context.is_ok());
            manager
                .configuration
                .test_hooks
                .insert("before_resource_verification", move || {
                    std::fs::write(guide.join("next"), GUIDE.replace("Shared", "New")).unwrap();
                    std::fs::rename(guide.join("next"), guide.join("SKILL.md")).unwrap();
                });
            let changed = capture();
            assert!(changed.context.is_err());
            assert!(capture().context.is_ok());
        })
        .await
        .unwrap();
        fixture.close().await;
        let _ = client.kill().await;
    }))
    .await;
}
