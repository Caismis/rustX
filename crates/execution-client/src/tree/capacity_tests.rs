use super::*;
use rustx_execution_protocol::ReadError;
use std::fs;
use std::os::unix::fs::{FileExt as _, PermissionsExt as _, symlink};
use std::path::PathBuf;

fn fixture() -> (tempfile::TempDir, PackageDirectory) {
    let temp = tempfile::tempdir().unwrap();
    let root = PackageDirectory::open(&temp.path().canonicalize().unwrap()).unwrap();
    (temp, root)
}

fn run(root: &PackageDirectory, request: &TreeMutation) -> ClientReply {
    mutate(root, &Arbitration::new(), request, &mut |_| Ok(()))
}

fn copy() -> TreeMutation {
    TreeMutation::Copy {
        source: "source".into(),
        destination: "copy".into(),
        recursive: true,
    }
}

fn remove(path: &str) -> TreeMutation {
    TreeMutation::Remove {
        path: path.into(),
        recursive: true,
        force: false,
    }
}

fn success(reply: &ClientReply) -> TreeProgress {
    let ClientReply::TreeMutated(progress) = reply else {
        panic!("unexpected tree receipt {reply:?}")
    };
    *progress
}

const STAGE: &str = ".agents/skills/.rustx-skill-01234567-89ab-4def-8123-456789abcdef";

fn chunk(path: &Path, offset: u64, data: &[u8]) -> TreeMutation {
    TreeMutation::WriteUploadChunk {
        path: path.to_owned(),
        offset: offset.into(),
        data_base64: STANDARD.encode(data),
    }
}

#[test]
fn upload_chunks_only_target_canonical_batch_files() {
    let (temp, root) = fixture();
    let uploads = Path::new(".agents/uploads");
    let batch = "550e8400-e29b-41d4-a716-446655440000";
    for invalid in [uploads.join("invalid"), uploads.join("nested").join(batch)] {
        fs::create_dir_all(temp.path().join(&invalid)).unwrap();
        let path = invalid.join("file");
        assert_eq!(
            run(&root, &chunk(&path, 0, b"bytes")),
            ClientReply::Error {
                kind: ReadError::Invalid
            }
        );
        assert!(!temp.path().join(path).exists());
    }
    let directory = uploads.join(batch);
    fs::create_dir_all(temp.path().join(&directory)).unwrap();
    let file = directory.join("file");
    success(&run(&root, &chunk(&file, 0, b"ab")));
    success(&run(&root, &chunk(&file, 2, b"cd")));
    assert_eq!(fs::read(temp.path().join(file)).unwrap(), b"abcd");
}

#[test]
fn upload_batch_creation_refuses_an_existing_directory() {
    let (temp, root) = fixture();
    let path = PathBuf::from(".agents/uploads/550e8400-e29b-41d4-a716-446655440000");
    let existing = temp.path().join(&path);
    fs::create_dir_all(&existing).unwrap();
    fs::write(existing.join("keep"), b"original").unwrap();
    assert_eq!(
        run(
            &root,
            &TreeMutation::CreateDirectory {
                path,
                recursive: false
            }
        ),
        ClientReply::Error {
            kind: ReadError::Conflict
        }
    );
    assert_eq!(fs::read(existing.join("keep")).unwrap(), b"original");
}

#[test]
fn skill_chunks_and_modes_publish_empty_and_nested_files_without_overwrite() {
    let (temp, root) = fixture();
    let stage = Path::new(STAGE);
    let scripts = stage.join("scripts");
    fs::create_dir_all(temp.path().join(&scripts)).unwrap();
    let empty = stage.join("empty");
    let file = scripts.join("run");
    success(&run(&root, &chunk(&empty, 0, b"")));
    success(&run(&root, &chunk(&file, 0, b"abc")));
    for request in [
        chunk(&empty, 0, b"x"),
        chunk(&file, 0, b"x"),
        chunk(&file, 2, b"x"),
    ] {
        assert_eq!(
            run(&root, &request),
            ClientReply::Error {
                kind: ReadError::Conflict
            }
        );
    }
    success(&run(&root, &chunk(&file, 3, b"def")));
    for (path, mode) in [(file, 0o4750), (scripts, 0o555)] {
        assert_eq!(
            success(&run(&root, &TreeMutation::SetSkillMode { path, mode }))
                .changes
                .get(),
            1
        );
    }
    let destination = Path::new(".agents/skills/demo");
    success(&run(
        &root,
        &TreeMutation::PublishDirectory {
            source: stage.to_owned(),
            identity: root.entry_metadata(stage).unwrap().identity,
            destination: destination.to_owned(),
            root_mode: 0o755,
        },
    ));
    let package = temp.path().join(destination);
    assert_eq!(fs::read(package.join("scripts/run")).unwrap(), b"abcdef");
    assert_eq!(fs::read(package.join("empty")).unwrap(), [] as [u8; 0]);
    for (entry, mode) in [("", 0o755), ("scripts", 0o555), ("scripts/run", 0o750)] {
        assert_eq!(
            fs::metadata(package.join(entry)).unwrap().mode() & 0o7777,
            mode
        );
    }
}

#[test]
fn abort_and_publish_refuse_a_replaced_skill_stage() {
    let (temp, root) = fixture();
    let stage = temp.path().join(STAGE);
    fs::create_dir_all(&stage).unwrap();
    let identity = root.entry_metadata(Path::new(STAGE)).unwrap().identity;
    fs::rename(&stage, temp.path().join("away")).unwrap();
    fs::create_dir(&stage).unwrap();
    fs::write(stage.join("neighbor"), b"keep").unwrap();
    for request in [
        TreeMutation::PublishDirectory {
            source: STAGE.into(),
            destination: ".agents/skills/demo".into(),
            identity: identity.clone(),
            root_mode: 0o700,
        },
        TreeMutation::DiscardSkillStage {
            path: STAGE.into(),
            identity,
        },
    ] {
        assert_eq!(
            run(&root, &request),
            ClientReply::Error {
                kind: ReadError::Conflict
            }
        );
        assert_eq!(fs::read(stage.join("neighbor")).unwrap(), b"keep");
    }
}

#[test]
fn skill_writes_and_modes_reject_non_stage_paths_and_links() {
    let (temp, root) = fixture();
    let stage = temp.path().join(STAGE);
    fs::create_dir_all(&stage).unwrap();
    let outside = temp.path().join("outside");
    fs::write(&outside, b"keep").unwrap();
    let original = fs::metadata(&outside).unwrap().mode();
    symlink(&outside, stage.join("link")).unwrap();
    symlink(temp.path(), stage.join("dir")).unwrap();
    fs::hard_link(&outside, stage.join("hard")).unwrap();
    for path in [
        STAGE,
        ".agents/skills/demo/file",
        ".agents/skills/.rustx-skill-invalid/file",
        "outside",
    ] {
        for request in [
            chunk(Path::new(path), 0, b"new"),
            TreeMutation::SetSkillMode {
                path: path.into(),
                mode: 0o700,
            },
        ] {
            assert_eq!(
                run(&root, &request),
                ClientReply::Error {
                    kind: ReadError::Invalid
                }
            );
        }
    }
    for name in ["link", "dir/outside", "hard", "../demo"] {
        let path = Path::new(STAGE).join(name);
        for request in [
            chunk(&path, 4, b"x"),
            TreeMutation::SetSkillMode { path, mode: 0o700 },
        ] {
            assert!(matches!(run(&root, &request), ClientReply::Error { .. }));
        }
    }
    assert_eq!(fs::read(&outside).unwrap(), b"keep");
    assert_eq!(fs::metadata(outside).unwrap().mode(), original);
}

fn retirement(root: &PackageDirectory) -> TreeMutation {
    let path = PathBuf::from(".agents/skills/demo");
    TreeMutation::RetireSkill {
        directory_revision: root.entry_metadata(&path).unwrap().revision,
        instruction_revision: root
            .entry_metadata(&path.join("SKILL.md"))
            .unwrap()
            .revision,
        path,
    }
}

#[test]
fn retire_skill_cleans_large_read_only_trees_and_preserves_neighbors() {
    let (temp, root) = fixture();
    let package = temp.path().join(".agents/skills/demo");
    let deep = package.join(std::iter::repeat_n("d", 130).collect::<PathBuf>());
    fs::create_dir_all(&deep).unwrap();
    fs::write(package.join("SKILL.md"), b"demo").unwrap();
    let neighbor = package.with_file_name("keep");
    fs::write(&neighbor, b"keep").unwrap();
    symlink(&neighbor, deep.join("link")).unwrap();
    for i in 0..=rustx_execution_protocol::skills::MAX_PACKAGE_ENTRIES {
        File::create(package.join(i.to_string())).unwrap();
    }
    for dir in [&deep, &package] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
    }
    success(&run(&root, &retirement(&root)));
    assert!(!package.exists());
    assert_eq!(fs::read(neighbor).unwrap(), b"keep");
    let retired = temp.path().join(".agents/.rustx-skill-retired");
    assert!(
        fs::read_dir(retired)
            .unwrap()
            .all(|entry| entry.unwrap().file_name() == ".rustx-owned")
    );
}

#[test]
fn retire_skill_distinguishes_stale_instructions_from_failure_after_rename() {
    let (temp, root) = fixture();
    let package = temp.path().join(".agents/skills/demo");
    fs::create_dir_all(&package).unwrap();
    fs::write(package.join("SKILL.md"), b"old").unwrap();
    let stale = retirement(&root);
    fs::write(package.join("SKILL.md"), b"updated").unwrap();
    assert_eq!(
        run(&root, &stale),
        ClientReply::Error {
            kind: ReadError::Conflict
        }
    );
    assert_eq!(fs::read(package.join("SKILL.md")).unwrap(), b"updated");
    FAIL_DIRECTORY_SYNC.set(true);
    assert!(
        matches!(run(&root, &retirement(&root)), ClientReply::TreeOutcomeUnknown { progress, kind: ReadError::Unavailable } if progress.changes.get() > 0)
    );
    assert!(!package.exists());
}

#[test]
fn copy_and_remove_4097_children_report_every_crossing() {
    const CHILDREN: u64 = 4097;
    let (temp, root) = fixture();
    let source = temp.path().join("source");
    fs::create_dir(&source).unwrap();
    for i in 0..CHILDREN {
        fs::write(source.join(i.to_string()), i.to_string()).unwrap();
    }
    let mut previous = TreeProgress::ZERO;
    let copied = success(&mutate(
        &root,
        &Arbitration::new(),
        &copy(),
        &mut |progress| {
            assert!(progress.steps > previous.steps);
            assert!(progress.changes >= previous.changes);
            previous = progress;
            Ok(())
        },
    ));
    assert!(previous.changes.get() > 0);
    assert_eq!(copied.changes.get(), CHILDREN + 1);
    let destination = temp.path().join("copy");
    for i in 0..CHILDREN {
        assert_eq!(
            fs::read_to_string(destination.join(i.to_string())).unwrap(),
            i.to_string()
        );
    }
    assert_eq!(
        success(&run(&root, &remove("copy"))).changes.get(),
        CHILDREN + 1
    );
    assert!(!destination.exists());
    assert_eq!(source.read_dir().unwrap().count() as u64, CHILDREN);
}

#[test]
fn deep_recursive_walk_and_deep_entry_paths_allow_move_without_overwrite() {
    let (temp, root) = fixture();
    let nested: PathBuf = std::iter::repeat_n("d", 65).collect();
    let source = Path::new("source").join(&nested);
    success(&run(
        &root,
        &TreeMutation::CreateDirectory {
            path: source.clone(),
            recursive: true,
        },
    ));
    fs::write(temp.path().join(&source).join("file"), b"nested").unwrap();
    assert_eq!(success(&run(&root, &copy())).changes.get(), 67);
    let copied = Path::new("copy").join(&nested).join("file");
    let original = source.join("file");
    assert_eq!(
        run(
            &root,
            &TreeMutation::Move {
                source: copied.clone(),
                destination: original.clone()
            }
        ),
        ClientReply::Error {
            kind: ReadError::Conflict
        }
    );
    assert_eq!(fs::read(temp.path().join(original)).unwrap(), b"nested");
    success(&run(
        &root,
        &TreeMutation::Move {
            source: copied,
            destination: source.join("moved"),
        },
    ));
    assert_eq!(
        fs::read(temp.path().join(source).join("moved")).unwrap(),
        b"nested"
    );
    success(&run(
        &root,
        &TreeMutation::Move {
            source: "copy".into(),
            destination: "renamed".into(),
        },
    ));
    assert_eq!(success(&run(&root, &remove("renamed"))).changes.get(), 66);
    assert_eq!(success(&run(&root, &remove("source"))).changes.get(), 68);
}

#[test]
#[ignore = "writes a 300 MiB destination to prove the large-copy contract"]
fn copy_300_mib_streams_past_individual_and_cumulative_limits() {
    let (temp, root) = fixture();
    fs::create_dir(temp.path().join("source")).unwrap();
    let sizes = [("a", 300_u64 * 1024 * 1024), ("b", 3)];
    for (name, size) in sizes {
        let file = File::create(temp.path().join("source").join(name)).unwrap();
        file.write_all_at(b"end", size - 3).unwrap();
    }
    let progress = success(&run(&root, &copy()));
    assert_eq!(progress.staged_bytes.get(), 300 * 1024 * 1024 + 3);
    for (name, size) in sizes {
        let copied = File::open(temp.path().join("copy").join(name)).unwrap();
        assert_eq!(copied.metadata().unwrap().len(), size);
        let mut tail = [0; 3];
        copied.read_exact_at(&mut tail, size - 3).unwrap();
        assert_eq!(&tail, b"end");
    }
}

#[test]
fn replaced_source_during_a_copy_slice_cannot_publish_stale_bytes() {
    let (temp, root) = fixture();
    let source = temp.path().join("source");
    File::create(&source)
        .unwrap()
        .set_len(10 * 1024 * 1024)
        .unwrap();
    let mut swapped = false;
    let reply = mutate(&root, &Arbitration::new(), &copy(), &mut |progress| {
        if !swapped && progress.staged_bytes.get() > 0 {
            fs::rename(&source, temp.path().join("old"))?;
            fs::write(&source, b"replacement")?;
            swapped = true;
        }
        Ok(())
    });
    assert!(swapped);
    assert_eq!(
        reply,
        ClientReply::Error {
            kind: ReadError::Conflict
        }
    );
    assert_eq!(fs::read(source).unwrap(), b"replacement");
    assert!(!temp.path().join("copy").exists());
    assert_eq!(temp.path().read_dir().unwrap().count(), 2);
}

#[test]
fn partial_delete_reports_unlinks_and_preserves_a_replaced_directory() {
    let (temp, root) = fixture();
    let source = temp.path().join("source");
    let retired = temp.path().join("retired");
    fs::create_dir(&source).unwrap();
    for i in 0..256 {
        fs::write(source.join(i.to_string()), b"x").unwrap();
    }
    let reply = mutate(
        &root,
        &Arbitration::new(),
        &remove("source"),
        &mut |progress| {
            if progress.changes.get() != 0 && !retired.exists() {
                fs::rename(&source, &retired)?;
                fs::create_dir(&source)?;
                fs::write(source.join("keep"), b"replacement")?;
            }
            Ok(())
        },
    );
    let ClientReply::TreeOutcomeUnknown { progress, .. } = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(
        progress.changes.get() + retired.read_dir().unwrap().count() as u64,
        256
    );
    assert_eq!(fs::read(source.join("keep")).unwrap(), b"replacement");
}

#[test]
fn rename_sync_failure_is_unknown_and_links_are_never_followed() {
    let (temp, root) = fixture();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("keep"), b"private").unwrap();
    symlink(outside.path(), temp.path().join("source")).unwrap();
    assert_eq!(
        run(&root, &copy()),
        ClientReply::Error {
            kind: ReadError::Denied
        }
    );
    FAIL_DIRECTORY_SYNC.set(true);
    let reply = run(
        &root,
        &TreeMutation::Move {
            source: "source".into(),
            destination: "link".into(),
        },
    );
    let ClientReply::TreeOutcomeUnknown {
        progress,
        kind: ReadError::Unavailable,
    } = reply
    else {
        panic!("{reply:?}")
    };
    assert_eq!(progress.changes.get(), 1);
    assert!(temp.path().join("link").is_symlink());
    success(&run(&root, &remove("link")));
    assert_eq!(fs::read(outside.path().join("keep")).unwrap(), b"private");
}
