use super::*;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

fn write_skill(home: &Path) -> PathBuf {
    let package = home.join("rustx/.agents/skills/guide");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        package.join("SKILL.md"),
        "---\nname: guide\ndescription: Host guide\n---\nHost instructions\n",
    )
    .unwrap();
    std::fs::write(package.join("attachment"), "Host attachment").unwrap();
    package
}

fn launcher(
    mount: &Path,
    source: &Path,
    target_suffix: &str,
    cache: Option<(&Path, &Path)>,
) -> PathBuf {
    let binary = std::env::current_exe()
        .unwrap()
        .with_file_name("rustx-execution-client");
    std::os::unix::fs::symlink(binary, mount.join("client-real")).unwrap();
    std::os::unix::fs::symlink(source, mount.join("overlay")).unwrap();
    let cache_mounts = if let Some((cache, lock)) = cache {
        std::os::unix::fs::symlink(cache, mount.join("cache")).unwrap();
        std::os::unix::fs::symlink(lock, mount.join("lock")).unwrap();
        "--bind \"$bin/cache\" \"$HOME/rustx/.agents/skills/.rustx-sync\" --bind \"$bin/lock\" \"$HOME/rustx/.agents/skills/.rustx-sync-lock\""
    } else {
        ""
    };
    let path = mount.join("client");
    let script = format!(
        r#"#!/bin/sh
set -eu
bin=${{0%/*}}
unset RUSTX_CLIENT_DOMAIN_STAGING
exec /usr/bin/bwrap --die-with-parent --ro-bind / / --bind "$bin/overlay" "$HOME/{target_suffix}" {cache_mounts} --dev /dev -- "$bin/client-real" "$@"
"#
    );
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn catalog_path(fixture: &Fixture) -> PathBuf {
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
        .find(|entry| entry.name == "guide")
        .unwrap()
        .location
        .clone()
        .into()
}

pub(super) async fn start_client_with_separate_home(
    fixture: &Fixture,
    base: &Path,
) -> tokio::process::Child {
    std::fs::create_dir(base.join("client-home")).unwrap();
    let binary = std::env::current_exe()
        .unwrap()
        .with_file_name("rustx-execution-client");
    std::os::unix::fs::symlink(binary, base.join("client-real")).unwrap();
    let program = base.join("launch");
    std::fs::write(
        &program,
        r#"#!/bin/sh
set -eu
base=${0%/*}
export HOME="$base/client-home"
exec "$base/client-real" "$@"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    fixture.start_execution_via(0, Some(&program)).await
}

const REVISED_SKILL: &str =
    "---\nname: guide\ndescription: Revised guide\n---\nRevised instructions\n";

fn replace_skill_marker(package: &Path) {
    let next_marker = package.join("next-marker");
    std::fs::write(&next_marker, REVISED_SKILL).unwrap();
    std::fs::rename(&next_marker, package.join("SKILL.md")).unwrap();
}

fn cache_versions(client_home: &Path) -> std::collections::BTreeSet<PathBuf> {
    let cache = client_home.join("rustx/.agents/skills/.rustx-sync");
    std::fs::read_dir(cache)
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| entry.path().is_dir())
        .flat_map(|entry| std::fs::read_dir(entry.path()).unwrap())
        .map(Result::unwrap)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn skill_read_revalidates_without_publishing_new_user_skills() {
    use crate::local_runtime::configuration::settings::{SettingsError, SourceTarget};
    use crate::local_runtime::skill_management::{SkillContentKind, install_read_page_gate};
    use base64::Engine as _;
    use std::sync::atomic::{AtomicU64, Ordering};

    for change_selected in [false, true] {
        Box::pin(bounded(async {
            let fixture = Fixture::with_session_count(None, 1).await;
            let home = fixture
                .manager
                .configuration
                .source_bindings()
                .home_directory
                .clone();
            let package = write_skill(&home);
            let expected: u64 = ["SKILL.md", "attachment"]
                .iter()
                .map(|name| std::fs::metadata(package.join(name)).unwrap().len())
                .sum();
            let temporary = tempfile::tempdir().unwrap();
            let base = temporary.path().canonicalize().unwrap();
            let mut client = start_client_with_separate_home(&fixture, &base).await;
            let endpoint = fixture
                .manager
                .execution_endpoint(&fixture.sessions[0].id)
                .unwrap();
            let transferred = std::sync::Arc::new(AtomicU64::new(0));
            let counted = transferred.clone();
            endpoint.on_user_skill_chunk(move |bytes| {
                counted.fetch_add(bytes, Ordering::SeqCst);
            });
            let (entered, paged) = tokio::sync::oneshot::channel();
            let (resume, resumed) = std::sync::mpsc::channel();
            install_read_page_gate(
                fixture
                    .manager
                    .configuration
                    .source_bindings()
                    .config_path
                    .clone(),
                (entered, resumed),
            );
            let manager = fixture.manager.clone();
            let target = SourceTarget::Workspace {
                directory: fixture.workspaces[0].clone(),
            };
            let read = tokio::spawn(async move {
                manager
                    .skill_read(
                        target,
                        Some(endpoint),
                        "guide".into(),
                        SkillContentKind::Instructions,
                        0,
                        32,
                        None,
                        (),
                    )
                    .await
            });
            paged.await.unwrap();
            assert_eq!(transferred.load(Ordering::SeqCst), expected);
            let client_home = base.join("client-home");
            let before = cache_versions(&client_home);
            assert_eq!(before.len(), 1);
            let other = home.join("rustx/.agents/skills/other");
            std::fs::create_dir_all(&other).unwrap();
            std::fs::write(
                other.join("SKILL.md"),
                "---\nname: other\ndescription: New Skill\n---\nNew content\n",
            )
            .unwrap();
            if change_selected {
                replace_skill_marker(&package);
            }
            resume.send(()).unwrap();
            let result = read.await.unwrap();
            if change_selected {
                assert!(matches!(result, Err(SettingsError::Invalid)), "{result:?}");
            } else {
                let page = result.unwrap();
                assert_eq!(
                    base64::engine::general_purpose::STANDARD
                        .decode(page.data_base64)
                        .unwrap(),
                    &std::fs::read(package.join("SKILL.md")).unwrap()[..32]
                );
                assert_eq!(page.next_offset, Some(32));
            }
            assert_eq!(transferred.load(Ordering::SeqCst), expected);
            assert_eq!(cache_versions(&client_home), before);
            fixture.close().await;
            let _ = client.kill().await;
        }))
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn copied_user_skill_is_pinned_until_its_last_snapshot_reader_finishes() {
    use rustix::fs::{FlockOperation, flock};
    use std::sync::Arc;

    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let home = fixture
            .manager
            .configuration
            .source_bindings()
            .home_directory
            .clone();
        let source = write_skill(&home);
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path().canonicalize().unwrap();
        let mut client = start_client_with_separate_home(&fixture, &base).await;
        let endpoint = fixture
            .manager
            .execution_endpoint(&fixture.sessions[0].id)
            .unwrap();
        let capture = || {
            let home = home.clone();
            let endpoint = endpoint.clone();
            tokio::task::spawn_blocking(move || {
                let discovery = crate::skills::SkillDiscovery::user(&home);
                crate::skills::SkillSnapshot::from_discovery(
                    discovery.discover_bound(&endpoint).unwrap(),
                )
            })
        };
        let published = Arc::new(capture().await.unwrap());
        let reader = Arc::clone(&published);
        let old = PathBuf::from(&reader.catalog_entries()[0].location);
        let old_lease = old.parent().unwrap().parent().unwrap().join(".lease");
        let old_lease = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(old_lease)
            .unwrap();
        replace_skill_marker(&source);
        let current = capture().await.unwrap();
        assert_ne!(
            current.catalog_entries()[0].location,
            reader.catalog_entries()[0].location
        );
        drop(published);
        assert_eq!(
            flock(&old_lease, FlockOperation::NonBlockingLockExclusive).unwrap_err(),
            rustix::io::Errno::AGAIN
        );
        assert!(
            std::fs::read_to_string(&old)
                .unwrap()
                .contains("Host instructions")
        );
        drop(reader);
        loop {
            match flock(&old_lease, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => break,
                Err(rustix::io::Errno::AGAIN) => {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                Err(error) => panic!("check released Skill lease: {error}"),
            }
        }
        assert_eq!(
            std::fs::read_to_string(&current.catalog_entries()[0].location).unwrap(),
            REVISED_SKILL
        );
        fixture.close().await;
        let _ = client.kill().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn user_skill_atomic_save_between_capture_and_transfer_refreshes_the_catalog() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let home = fixture
            .manager
            .configuration
            .source_bindings()
            .home_directory
            .clone();
        let package = write_skill(&home);
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path().canonicalize().unwrap();
        let mut client = start_client_with_separate_home(&fixture, &base).await;
        let endpoint = fixture
            .manager
            .execution_endpoint(&fixture.sessions[0].id)
            .unwrap();
        let (captured, capture_ready) = tokio::sync::oneshot::channel();
        let (resume, new_marker_ready) = std::sync::mpsc::channel();
        endpoint.after_user_skill_capture(move || {
            captured.send(()).unwrap();
            new_marker_ready.recv().unwrap();
        });
        let capture = tokio::task::spawn_blocking(move || {
            crate::skills::SkillDiscovery::user(&home).discover_bound(&endpoint)
        });
        capture_ready.await.unwrap();
        replace_skill_marker(&package);
        resume.send(()).unwrap();

        let catalog = capture.await.unwrap().unwrap();
        let skill = catalog
            .packages
            .iter()
            .find(|skill| skill.name() == "guide")
            .unwrap();
        assert_eq!(skill.description(), "Revised guide");
        let published = Path::new(skill.location());
        assert!(published.starts_with(base.join("client-home/rustx/.agents/skills/.rustx-sync")));
        assert_eq!(std::fs::read_to_string(published).unwrap(), REVISED_SKILL);
        fixture.close().await;
        let _ = client.kill().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discarded_user_skill_transfer_can_continue_in_a_new_batch() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let home = fixture
            .manager
            .configuration
            .source_bindings()
            .home_directory
            .clone();
        let package = write_skill(&home);
        let expected_bytes = ["SKILL.md", "attachment"]
            .iter()
            .map(|name| std::fs::metadata(package.join(name)).unwrap().len())
            .sum();
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path().canonicalize().unwrap();
        let mut client = start_client_with_separate_home(&fixture, &base).await;
        let endpoint = fixture
            .manager
            .execution_endpoint(&fixture.sessions[0].id)
            .unwrap();
        let (copied, copy_ready) = tokio::sync::oneshot::channel();
        let (resume, new_marker_ready) = std::sync::mpsc::channel();
        endpoint.after_user_skill_transfer(expected_bytes, move || {
            copied.send(()).unwrap();
            new_marker_ready.recv().unwrap();
        });
        let capture = tokio::task::spawn_blocking(move || {
            crate::skills::SkillDiscovery::user(&home).discover_bound(&endpoint)
        });
        copy_ready.await.unwrap();
        replace_skill_marker(&package);
        resume.send(()).unwrap();
        let catalog = capture.await.unwrap().unwrap();
        let guide = catalog
            .packages
            .iter()
            .find(|skill| skill.name() == "guide")
            .unwrap();
        assert_eq!(guide.description(), "Revised guide");
        assert_eq!(
            std::fs::read_to_string(guide.location()).unwrap(),
            REVISED_SKILL
        );
        fixture.close().await;
        let _ = client.kill().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replacement_during_marker_stream_retries_with_the_new_marker() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let home = fixture
            .manager
            .configuration
            .source_bindings()
            .home_directory
            .clone();
        let package = write_skill(&home);
        std::fs::remove_file(package.join("attachment")).unwrap();
        std::fs::write(
            package.join("SKILL.md"),
            format!(
                "---\nname: guide\ndescription: Host guide\n---\n{}",
                "x".repeat(2 * rustx_execution_protocol::skills::MAX_SKILL_CHUNK_BYTES)
            ),
        )
        .unwrap();
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path().canonicalize().unwrap();
        let mut client = start_client_with_separate_home(&fixture, &base).await;
        let endpoint = fixture
            .manager
            .execution_endpoint(&fixture.sessions[0].id)
            .unwrap();
        let (streaming, started) = tokio::sync::oneshot::channel();
        let (resume, replaced) = std::sync::mpsc::channel();
        let mut streaming = Some(streaming);
        endpoint.on_user_skill_chunk(move |_| {
            if let Some(streaming) = streaming.take() {
                streaming.send(()).unwrap();
                replaced.recv().unwrap();
            }
        });
        let capture = tokio::task::spawn_blocking(move || {
            crate::skills::SkillDiscovery::user(&home).discover_bound(&endpoint)
        });
        started.await.unwrap();
        replace_skill_marker(&package);
        resume.send(()).unwrap();
        let catalog = capture.await.unwrap().unwrap();
        let skill = catalog
            .packages
            .iter()
            .find(|skill| skill.name() == "guide")
            .unwrap();
        assert_eq!(skill.description(), "Revised guide");
        assert_eq!(
            std::fs::read_to_string(skill.location()).unwrap(),
            REVISED_SKILL
        );
        fixture.close().await;
        let _ = client.kill().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn verification_rejects_changed_skill_without_transferring_it_again() {
    use std::sync::atomic::{AtomicU64, Ordering};
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let home = fixture
            .manager
            .configuration
            .source_bindings()
            .home_directory
            .clone();
        let package = write_skill(&home);
        let expected: u64 = ["SKILL.md", "attachment"]
            .iter()
            .map(|name| std::fs::metadata(package.join(name)).unwrap().len())
            .sum();
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path().canonicalize().unwrap();
        let mut client = start_client_with_separate_home(&fixture, &base).await;
        let endpoint = fixture
            .manager
            .execution_endpoint(&fixture.sessions[0].id)
            .unwrap();
        let transferred = std::sync::Arc::new(AtomicU64::new(0));
        let counted = transferred.clone();
        endpoint.on_user_skill_chunk(move |bytes| {
            counted.fetch_add(bytes, Ordering::SeqCst);
        });
        let (captured, ready) = tokio::sync::oneshot::channel();
        let (resume, replaced) = std::sync::mpsc::channel();
        fixture.manager.configuration.test_hooks.insert(
            "before_resource_verification",
            move || {
                captured.send(()).unwrap();
                replaced.recv().unwrap();
            },
        );
        let manager = fixture.manager.clone();
        let input = crate::local_runtime::configuration::SessionConfigInput::new(
            fixture.workspaces[0].clone(),
        );
        let capture = tokio::task::spawn_blocking(move || {
            manager.configuration.capture_session_application(
                &input,
                &manager.credentials,
                Some(&endpoint),
            )
        });
        ready.await.unwrap();
        assert_eq!(transferred.load(Ordering::SeqCst), expected);
        std::fs::write(
            package.join("next-marker"),
            "---\nname: guide\ndescription: Host guide\n---\nChanged body only\n",
        )
        .unwrap();
        std::fs::rename(package.join("next-marker"), package.join("SKILL.md")).unwrap();
        resume.send(()).unwrap();
        let captured = capture.await.unwrap().unwrap();
        assert!(
            captured.context.is_err(),
            "changed Skill definitions were accepted"
        );
        assert_eq!(transferred.load(Ordering::SeqCst), expected);
        fixture.close().await;
        let _ = client.kill().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn symlinked_home_with_no_collection_still_binds() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_user_root_alias(false).await;
        let physical = fixture
            .manager
            .configuration
            .source_bindings()
            .home_directory
            .clone();
        assert!(
            std::fs::symlink_metadata(physical.with_file_name("home"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let collection = physical.join("rustx/.agents/skills");
        if collection.exists() {
            std::fs::remove_dir(&collection).unwrap();
        }
        assert!(!collection.exists());
        let created = fixture
            .manager
            .create_session(
                crate::local_runtime::session::SessionPersistentState::from_input(
                    &crate::local_runtime::configuration::SessionConfigInput::new(
                        fixture.workspaces[0].clone(),
                    ),
                ),
            )
            .await
            .unwrap();
        assert!(
            fixture
                .manager
                .execution_endpoint(&created.session.id)
                .unwrap()
                .control()
                .is_some()
        );
        fixture
            .manager
            .load(&created.session.id, None)
            .await
            .unwrap();
        let runtime = fixture
            .manager
            .configuration_runtime(&created.session.id)
            .unwrap();
        assert_eq!(
            runtime
                .runtime_resources()
                .capability()
                .skills()
                .catalog_entries(),
            []
        );
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        fixture.manager.join_local_sessions().await;
        fixture.manager.shutdown_workspace_machine().await.unwrap();
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn symlinked_product_with_invalid_user_collection_still_binds() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_user_root_alias(true).await;
        let home = &fixture
            .manager
            .configuration
            .source_bindings()
            .home_directory;
        let collection = home.join("rustx/.agents/skills");
        if collection.exists() {
            std::fs::remove_dir(&collection).unwrap();
        }
        std::fs::create_dir_all(collection.parent().unwrap()).unwrap();
        std::fs::write(&collection, "not a directory").unwrap();
        assert_ne!(collection, collection.canonicalize().unwrap());

        let mut client = fixture.start_execution(0).await;
        fixture.load(0).await.unwrap().unwrap();
        let runtime = fixture
            .manager
            .configuration_runtime(&fixture.sessions[0].id)
            .unwrap();
        let resources = runtime.runtime_resources();
        let skills = resources.capability().skills();
        assert_eq!(
            skills.catalog_entries(),
            [] as [rustx_transcript::context::code_mode::SkillCatalogEntry; 0]
        );
        assert!(skills.diagnostics().iter().any(|diagnostic| matches!(
            diagnostic,
            crate::skills::SkillDiagnostic::SourceRootInvalid {
                source: rustx_packages::skills::source::SkillSource::User,
                detail,
                ..
            } if detail == "Skill collection is not a directory"
        )));
        fixture.close().await;
        let _ = client.kill().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn symlinked_product_root_publishes_a_readable_physical_path() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_user_root_alias(true).await;
        let home = fixture
            .manager
            .configuration
            .source_bindings()
            .home_directory
            .clone();
        let product = home.join("rustx");
        let physical = home.join("user-product");
        assert!(
            std::fs::symlink_metadata(&product)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let package = write_skill(&home);
        let mut client = fixture.start_execution(0).await;
        fixture.load(0).await.unwrap().unwrap();
        assert_eq!(
            catalog_path(&fixture),
            physical.join(".agents/skills/guide/SKILL.md")
        );
        fixture.close().await;
        let _ = client.kill().await;
        assert_eq!(
            std::fs::read_to_string(package.join("attachment")).unwrap(),
            "Host attachment"
        );
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in bwrap proof; run test-support/prove_execution_mount_view.sh"]
async fn collection_overlay_is_copied_even_when_product_root_is_shared() {
    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let home = fixture
            .manager
            .configuration
            .source_bindings()
            .home_directory
            .clone();
        let package = write_skill(&home);
        let physical = tempfile::Builder::new()
            .prefix("rustx-skill-overlay-")
            .tempdir_in("/dev/shm")
            .unwrap();
        let mount = tempfile::tempdir().unwrap();
        let launcher = launcher(mount.path(), physical.path(), "rustx/.agents/skills", None);
        let mut client = fixture.start_execution_via(0, Some(&launcher)).await;
        fixture.load(0).await.unwrap().unwrap();
        let location = catalog_path(&fixture);
        let client_collection = home.join("rustx/.agents/skills");
        let relative = location.strip_prefix(&client_collection).unwrap();
        assert!(relative.starts_with(".rustx-sync"));
        let copied = physical.path().join(relative);
        assert!(
            std::fs::read_to_string(&copied)
                .unwrap()
                .contains("Host instructions")
        );
        assert_eq!(
            std::fs::read_to_string(copied.parent().unwrap().join("attachment")).unwrap(),
            "Host attachment"
        );
        assert!(!client_collection.join(".rustx-sync").exists());
        fixture.close().await;
        let _ = client.kill().await;
        assert!(package.join("SKILL.md").is_file());
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in bwrap proof; run test-support/prove_execution_mount_view.sh"]
async fn collection_root_package_copies_attachments_without_sync_state() {
    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let collection = fixture
            .manager
            .configuration
            .source_bindings()
            .home_directory
            .join("rustx/.agents/skills");
        std::fs::create_dir_all(collection.join(".rustx-sync")).unwrap();
        std::fs::create_dir(collection.join(".rustx-sync-proof")).unwrap();
        std::fs::create_dir(collection.join(".rustx-sync-proof-data")).unwrap();
        std::fs::write(collection.join(".rustx-sync-lock"), []).unwrap();
        std::fs::write(
            collection.join(".rustx-sync/other-version"),
            "another cached skill",
        )
        .unwrap();
        std::fs::write(
            collection.join("SKILL.md"),
            "---\nname: guide\ndescription: Host guide\n---\n",
        )
        .unwrap();
        std::fs::write(collection.join("attachment"), "Host attachment").unwrap();

        let physical = tempfile::tempdir_in("/dev/shm").unwrap();
        let mount = tempfile::tempdir().unwrap();
        let launcher = launcher(mount.path(), physical.path(), "rustx/.agents/skills", None);
        let mut client = fixture.start_execution_via(0, Some(&launcher)).await;
        fixture.load(0).await.unwrap().unwrap();
        let location = catalog_path(&fixture);
        let relative = location.strip_prefix(collection).unwrap();
        let marker = physical.path().join(relative);
        let package = marker.parent().unwrap();
        assert!(marker.is_file());
        assert_eq!(
            std::fs::read_to_string(package.join("attachment")).unwrap(),
            "Host attachment"
        );
        for name in [
            ".rustx-sync",
            ".rustx-sync-lock",
            ".rustx-sync-proof",
            ".rustx-sync-proof-data",
        ] {
            assert!(!package.join(name).exists());
        }
        fixture.close().await;
        let _ = client.kill().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in bwrap proof; run test-support/prove_execution_mount_view.sh"]
async fn package_overlay_is_copied_even_when_collection_is_shared() {
    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let home = fixture
            .manager
            .configuration
            .source_bindings()
            .home_directory
            .clone();
        let package = write_skill(&home);
        let physical = tempfile::Builder::new()
            .prefix("rustx-package-overlay-")
            .tempdir_in("/dev/shm")
            .unwrap();
        std::fs::copy(package.join("SKILL.md"), physical.path().join("SKILL.md")).unwrap();
        std::fs::write(physical.path().join("attachment"), "Client attachment").unwrap();
        let collection = home.join("rustx/.agents/skills");
        std::fs::create_dir(collection.join(".rustx-sync")).unwrap();
        std::fs::write(collection.join(".rustx-sync-lock"), []).unwrap();
        let cache = tempfile::Builder::new()
            .prefix("rustx-cache-overlay-")
            .tempdir_in("/dev/shm")
            .unwrap();
        std::fs::write(
            cache.path().join(".rustx-owned"),
            b"rustx user skill cache v1\n",
        )
        .unwrap();
        let lock = tempfile::NamedTempFile::new_in("/dev/shm").unwrap();
        let mount = tempfile::tempdir().unwrap();
        let launcher = launcher(
            mount.path(),
            physical.path(),
            "rustx/.agents/skills/guide",
            Some((cache.path(), lock.path())),
        );
        let mut client = fixture.start_execution_via(0, Some(&launcher)).await;
        fixture.load(0).await.unwrap().unwrap();
        let location = catalog_path(&fixture);
        assert!(location.starts_with(home.join("rustx/.agents/skills/.rustx-sync")));
        let relative = location
            .strip_prefix(collection.join(".rustx-sync"))
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(
                cache
                    .path()
                    .join(relative)
                    .parent()
                    .unwrap()
                    .join("attachment")
            )
            .unwrap(),
            "Host attachment"
        );
        assert_eq!(
            std::fs::read_to_string(physical.path().join("attachment")).unwrap(),
            "Client attachment"
        );
        fixture.close().await;
        let _ = client.kill().await;
        assert_eq!(
            std::fs::read_to_string(package.join("attachment")).unwrap(),
            "Host attachment"
        );
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_host_attachment_timeout_releases_client_lock_and_allows_same_instance_recovery() {
    use rustix::fs::{FlockOperation, flock};
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let home = fixture
            .manager
            .configuration
            .source_bindings()
            .home_directory
            .clone();
        let package = write_skill(&home);
        std::fs::write(package.join("attachment"), vec![b'x'; 256 * 1024]).unwrap();
        let marker_bytes = std::fs::metadata(package.join("SKILL.md")).unwrap().len();
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path().canonicalize().unwrap();
        let mut client = start_client_with_separate_home(&fixture, &base).await;
        let pid = client.id();
        let endpoint = fixture
            .manager
            .execution_endpoint(&fixture.sessions[0].id)
            .unwrap();
        let (entered, held) = tokio::sync::oneshot::channel();
        let (resume, blocked) = std::sync::mpsc::channel();
        let mut entered = Some(entered);
        let mut sent = 0;
        endpoint.on_user_skill_chunk(move |bytes| {
            sent += bytes;
            if sent > marker_bytes
                && let Some(entered) = entered.take()
            {
                entered.send(()).unwrap();
                blocked.recv().unwrap();
            }
        });
        let cutoff = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let copying_endpoint = endpoint.clone();
        let copying_home = home.clone();
        let copying = tokio::task::spawn_blocking(move || {
            copying_endpoint.sync_user_skills(
                &copying_home,
                &rustx_transcript::runtime::cancellation::CancellationSignal::new(),
                cutoff,
            )
        });
        held.await.unwrap();
        let stale_timeout = endpoint.user_skill_pair_timeout_for_test(&home).unwrap();
        let original = endpoint.machine_pair_owner().control().unwrap();
        let cache = base.join("client-home/rustx/.agents/skills/.rustx-sync");
        let lock_path = std::fs::read_dir(&cache)
            .unwrap()
            .map(Result::unwrap)
            .map(|entry| entry.path().join(".lock"))
            .find(|path| path.is_file())
            .unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(lock_path)
            .unwrap();
        assert_eq!(
            flock(&lock, FlockOperation::NonBlockingLockExclusive),
            Err(rustix::io::Errno::AGAIN)
        );
        let error = copying.await.unwrap().err().unwrap();
        assert!(
            error
                .get_ref()
                .unwrap()
                .is::<rustx_execution_server::WriteOutcomeUnknown>()
        );
        assert!(endpoint.user_skill_flight_unsettled_for_test(&home));
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                match flock(&lock, FlockOperation::NonBlockingLockExclusive) {
                    Ok(()) => break,
                    Err(rustix::io::Errno::AGAIN) => {
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                    Err(error) => panic!("unexpected cache lock failure: {error}"),
                }
            }
        })
        .await
        .unwrap();
        assert!(endpoint.user_skill_flight_unsettled_for_test(&home));
        flock(&lock, FlockOperation::Unlock).unwrap();
        assert!(client.try_wait().unwrap().is_none());
        resume.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while endpoint.user_skill_flight_unsettled_for_test(&home) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        Fixture::admit_execution_pair(&endpoint).await;
        assert_eq!(client.id(), pid);
        let admitted = endpoint.machine_pair_owner().control().unwrap();
        assert!(!admitted.same_pair(&original));
        let rebound = endpoint.clone();
        tokio::task::spawn_blocking(move || {
            rebound.user_skills_inquiry(
                &rustx_execution_protocol::skills::Request::RootIdentity,
                std::time::Instant::now() + std::time::Duration::from_secs(3),
            )
        })
        .await
        .unwrap()
        .unwrap();
        assert!(endpoint.control().unwrap().same_pair(&admitted));
        stale_timeout();
        assert!(admitted.is_live());
        assert!(endpoint.control().unwrap().same_pair(&admitted));
        let current = fixture
            .reopen_session_context(&fixture.sessions[0].id)
            .await;
        assert!(current.control().unwrap().same_pair(&admitted));
        tokio::task::spawn_blocking(move || {
            current.user_skills_inquiry(
                &rustx_execution_protocol::skills::Request::RootIdentity,
                std::time::Instant::now() + std::time::Duration::from_secs(3),
            )
        })
        .await
        .unwrap()
        .unwrap();
        fixture.load(0).await.unwrap().unwrap();
        assert!(catalog_path(&fixture).starts_with(cache));
        fixture.close().await;
        let _ = client.kill().await;
        let _ = client.wait().await;
    }))
    .await;
}
