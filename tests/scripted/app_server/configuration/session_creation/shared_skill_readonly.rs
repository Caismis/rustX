//! Shared User Skill binding on a read-only collection.

use super::{Fixture, bounded};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rustx_execution_protocol::skills::{
    CACHE_DIRECTORY, CACHE_LOCK, COLLECTION_PROOF_DIRECTORY, COLLECTION_PROOF_PUBLICATION,
};

struct ReadOnlyCollection {
    path: PathBuf,
    original: std::fs::Permissions,
}

impl ReadOnlyCollection {
    fn new(path: &Path) -> Self {
        let original = std::fs::metadata(path).unwrap().permissions();
        let guard = Self {
            path: path.to_path_buf(),
            original,
        };
        std::fs::set_permissions(
            path,
            std::fs::Permissions::from_mode(guard.original.mode() & !0o222),
        )
        .unwrap();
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
                panic!("the Skill collection is writable despite read-only permissions");
            }
        }
        guard
    }
}

impl Drop for ReadOnlyCollection {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.path, self.original.clone());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn readonly_shared_user_package_binds_without_opening_cache() {
    // Root bypasses the permission checks this fixture relies on.
    if nix::unistd::geteuid().is_root() {
        return;
    }
    for deny_existing_lock in [false, true] {
        Box::pin(bounded(async {
            let fixture = Fixture::with_session_count(None, 1).await;
            let home = fixture
                .manager
                .configuration
                .source_bindings()
                .home_directory
                .clone();
            let package = home.join("rustx/.agents/skills/guide");
            let collection = package.parent().unwrap();
            std::fs::create_dir_all(&package).unwrap();
            let marker = package.join("SKILL.md");
            let attachment = package.join("reference.md");
            std::fs::write(
                &marker,
                "---\nname: guide\ndescription: Shared guide\n---\nRead reference.md.\n",
            )
            .unwrap();
            std::fs::write(&attachment, "Shared attachment.\n").unwrap();
            let lock = collection.join(CACHE_LOCK);
            let lock_before = deny_existing_lock.then(|| {
                std::fs::write(&lock, "do not open").unwrap();
                std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o000)).unwrap();
                let error = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&lock)
                    .unwrap_err();
                assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
                std::fs::metadata(&lock).unwrap()
            });
            let _read_only = ReadOnlyCollection::new(collection);
            let mut client = fixture.start_execution(0).await;
            let endpoint = fixture
                .manager
                .execution_endpoint(&fixture.sessions[0].id)
                .unwrap();
            let transferred = std::sync::Arc::new(AtomicU64::new(0));
            let counted = transferred.clone();
            endpoint.on_user_skill_chunk(move |bytes| {
                counted.fetch_add(bytes, Ordering::SeqCst);
            });
            fixture.load(0).await.unwrap().unwrap();

            let runtime = fixture
                .manager
                .configuration_runtime(&fixture.sessions[0].id)
                .unwrap();
            let resources = runtime.runtime_resources();
            let catalog = resources.capability().skills().catalog_entries();
            let guide = catalog.iter().find(|entry| entry.name == "guide").unwrap();
            let published = Path::new(&guide.location);
            assert_eq!(published, marker.canonicalize().unwrap());
            assert_eq!(
                std::fs::read_to_string(published.with_file_name("reference.md")).unwrap(),
                "Shared attachment.\n"
            );
            assert_eq!(transferred.load(Ordering::SeqCst), 0);
            assert!(!collection.join(CACHE_DIRECTORY).exists());
            assert!(!collection.join(COLLECTION_PROOF_DIRECTORY).exists());
            assert!(!collection.join(COLLECTION_PROOF_PUBLICATION).exists());
            if let Some(before) = lock_before {
                let after = std::fs::metadata(&lock).unwrap();
                assert_eq!(
                    (after.dev(), after.ino(), after.len(), after.mode()),
                    (before.dev(), before.ino(), before.len(), before.mode())
                );
            } else {
                assert!(!lock.exists());
            }
            fixture.close().await;
            let _ = client.kill().await;
            let _ = client.wait().await;
        }))
        .await;
    }
}
