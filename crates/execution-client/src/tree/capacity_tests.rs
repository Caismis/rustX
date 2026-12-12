use super::*;
use rustx_execution_protocol::ReadError;
use std::fs;
use std::os::unix::fs::{FileExt as _, symlink};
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
