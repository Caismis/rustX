use super::*;
use std::fs;
mod discovery;
mod global_attributes;
#[cfg(unix)]
mod path_identity;
mod raw;
mod sparse;
mod work;

fn tempdir() -> tempfile::TempDir {
    // File tools pass resolved mutation paths. Keep fixtures in the same path
    // domain as the canonical workspace, including macOS /var -> /private/var.
    tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(cwd)
        // Fixture commits must finish all writes before a test snapshots .git.
        // Detached auto-maintenance can otherwise remove its lock mid-assertion.
        .args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn snapshot_git(root: &Path, scratch: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(root)
        .env("GIT_OBJECT_DIRECTORY", scratch.join("git/objects"))
        .env(
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            root.join(".git/objects"),
        )
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn snapshot_paths(root: &Path, scratch: &Path, tree: &str) -> String {
    snapshot_git(root, scratch, &["ls-tree", "-r", "--name-only", tree])
}

fn repository() -> tempfile::TempDir {
    let dir = tempdir();
    git(dir.path(), &["init", "-q"]);
    fs::write(dir.path().join("tracked.txt"), "one\ntwo\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(
        dir.path(),
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "initial",
        ],
    );
    dir
}
fn start(cwd: &Path, store: &Arc<ChangesStore>, id: &str) -> Arc<ChangeRecording> {
    let cwd = cwd.canonicalize().unwrap();
    let root = rustx_confined_fs::PackageDirectory::open(&cwd).unwrap();
    ChangeRecording::start(
        id.to_owned(),
        cwd,
        Arc::new(root),
        Arc::clone(store),
        ProcessSignal::new(),
    )
}

#[tokio::test]
async fn snapshots_exclude_preexisting_edits_and_leave_index_objects_and_refs_untouched() {
    let dir = repository();
    let root = dir.path();
    let store = Arc::default();
    fs::write(root.join("tracked.txt"), "already dirty\ntwo\n").unwrap();
    fs::write(root.join("earlier.txt"), "prior untracked file\n").unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    let objects = git(root, &["count-objects", "-v"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    let record = start(root, &store, "a");
    record.before_tools().await;
    fs::write(root.join("tracked.txt"), "already dirty\nchanged\n").unwrap();
    fs::write(root.join("new.txt"), "created\n").unwrap();
    record.finish().await;
    let summary = store.summary("a").unwrap();
    assert_eq!(summary.total, 2);
    assert_eq!(
        summary
            .files
            .iter()
            .map(|f| f.display.as_str())
            .collect::<Vec<_>>(),
        vec!["new.txt", "tracked.txt"]
    );
    assert_eq!((summary.added, summary.deleted), (2, 1));
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(git(root, &["count-objects", "-v"]), objects);
    assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
    fs::write(root.join("tracked.txt"), "a later turn\n").unwrap();
    let diff = store.comparison("a", 1).await.unwrap().unwrap();
    assert_eq!(
        Some(diff.hunks[0].old_text.as_str()),
        Some("already dirty\ntwo\n")
    );
    assert_eq!(
        Some(diff.hunks[0].new_text.as_str()),
        Some("already dirty\nchanged\n")
    );
}

#[tokio::test]
async fn non_git_file_captures_coalesce_edits_and_use_final_content() {
    let dir = tempdir();
    let root = dir.path();
    let store = Arc::default();
    let path = root.join("a.txt");
    fs::write(&path, "original\n").unwrap();
    let record = start(root, &store, "a");
    record.before_tools().await;
    record.capture(&path);
    fs::write(&path, "middle\n").unwrap();
    record.capture(&path);
    fs::write(&path, "final\nnew\n").unwrap();
    record.finish().await;
    let summary = store.summary("a").unwrap();
    assert_eq!(summary.total, 1);
    assert_eq!((summary.added, summary.deleted), (2, 1));
    let diff = store.comparison("a", 0).await.unwrap().unwrap();
    assert_eq!(Some(diff.hunks[0].old_text.as_str()), Some("original\n"));
    assert_eq!(Some(diff.hunks[0].new_text.as_str()), Some("final\nnew\n"));
}

#[tokio::test]
async fn ignored_files_are_captured_and_net_zero_edits_leave_no_card() {
    let dir = repository();
    let root = dir.path();
    let store = Arc::default();
    fs::write(root.join(".gitignore"), "ignored.txt\n").unwrap();
    let path = root.join("ignored.txt");
    fs::write(&path, "before\n").unwrap();
    let record = start(root, &store, "a");
    record.before_tools().await;
    record.capture(&path);
    fs::write(&path, "after\n").unwrap();
    record.finish().await;
    let summary = store.summary("a").unwrap();
    assert_eq!(summary.files[0].display, "ignored.txt");
    let record = start(root, &store, "b");
    record.before_tools().await;
    record.capture(&path);
    fs::write(&path, "temporary\n").unwrap();
    fs::write(&path, "after\n").unwrap();
    record.finish().await;
    assert!(store.summary("b").is_none());
}

#[tokio::test]
async fn binary_oversized_deleted_and_renamed_files_keep_honest_comparisons() {
    let dir = repository();
    let root = dir.path();
    let store = Arc::default();
    let record = start(root, &store, "a");
    record.before_tools().await;
    fs::rename(root.join("tracked.txt"), root.join("renamed.txt")).unwrap();
    fs::write(root.join("binary.dat"), [0, 1, 2]).unwrap();
    fs::write(
        root.join("large.txt"),
        vec![b'a'; capture::MAX_FILE_BYTES + 1],
    )
    .unwrap();
    record.finish().await;
    let summary = store.summary("a").unwrap();
    assert_eq!(summary.total, 3);
    assert!(store.comparison("a", 0).await.unwrap().unwrap().binary);
    assert!(store.comparison("a", 1).await.unwrap().unwrap().oversized);
    let renamed = store.comparison("a", 2).await.unwrap().unwrap();
    assert_eq!(
        renamed.hunks,
        [] as [rustx_execution_protocol::changes::ComparisonHunk; 0]
    );
    assert!(store.comparison("a", 3).await.is_err());
    let record = start(root, &store, "b");
    record.before_tools().await;
    fs::remove_file(root.join("renamed.txt")).unwrap();
    record.finish().await;
    let deleted = store.comparison("b", 0).await.unwrap().unwrap();
    assert_eq!(Some(deleted.hunks[0].new_text.as_str()), Some(""));
}

#[tokio::test]
async fn no_tools_missing_attempt_and_bounded_file_lists_have_no_fabricated_state() {
    let dir = repository();
    let root = dir.path();
    let store = Arc::default();
    let record = start(root, &store, "empty");
    record.finish().await;
    assert!(store.summary("empty").is_none());
    assert!(store.comparison("missing", 0).await.unwrap().is_none());
    let record = start(root, &store, "many");
    record.before_tools().await;
    for i in 0..503 {
        fs::write(root.join(format!("file-{i:03}")), "x\n").unwrap();
    }
    record.finish().await;
    let summary = store.summary("many").unwrap();
    assert_eq!(summary.total, 503);
    let mut page = summary;
    let mut index = 0;
    let mut previous = None;
    loop {
        assert_eq!(page.offset, index);
        assert_eq!(page.previous_offset, previous);
        assert_eq!((page.total, page.added, page.deleted), (503, 503, 0));
        assert!((1..=32).contains(&page.files.len()));
        assert!(serde_json::to_vec(&page).unwrap().len() <= 96 * 1024);
        for file in &page.files {
            assert_eq!(file.display, format!("file-{index:03}"));
            index += 1;
        }
        let Some(next) = page.next_offset else { break };
        assert_eq!(next, index);
        previous = Some(page.offset);
        page = store.page("many", next).unwrap().unwrap();
    }
    assert_eq!(index, 503);
    assert!(store.page("many", 1).is_err());
    assert!(store.comparison("many", 503).await.is_err());
    fs::write(root.join("file-500"), "another turn\n").unwrap();
    let tail = store.comparison("many", 500).await.unwrap().unwrap();
    assert_eq!(tail.hunks[0].new_text, "x\n");
}

#[tokio::test]
async fn comparisons_treat_dynamic_route_and_unicode_file_names_literally() {
    let dir = repository();
    let root = dir.path();
    let store = Arc::default();
    fs::create_dir(root.join("[id]")).unwrap();
    let path = root.join("[id]/页面.tsx");
    fs::write(&path, "before\n").unwrap();
    let record = start(root, &store, "route");
    record.before_tools().await;
    fs::write(&path, "after\n").unwrap();
    record.finish().await;
    let summary = store.summary("route").unwrap();
    assert_eq!(summary.files[0].display, "[id]/页面.tsx");
    let diff = store.comparison("route", 0).await.unwrap().unwrap();
    assert_eq!(diff.hunks[0].old_text, "before\n");
    assert_eq!(diff.hunks[0].new_text, "after\n");
}

#[tokio::test]
async fn a_failed_repository_baseline_never_becomes_a_capture_only_record() {
    let dir = repository();
    let root = dir.path();
    let store = Arc::default();
    fs::write(root.join(".git/index"), "invalid index").unwrap();
    let record = start(root, &store, "failed");
    record.before_tools().await;
    let path = root.join("tracked.txt");
    record.capture(&path);
    fs::write(&path, "after\n").unwrap();
    record.finish().await;
    assert!(store.summary("failed").is_none());
}

#[tokio::test]
async fn review_git_endpoints_win_over_intermediate_file_tool_captures() {
    let dir = repository();
    let root = dir.path();
    let store = Arc::default();
    let path = root.join("tracked.txt");
    let record = start(root, &store, "restored");
    record.before_tools().await;
    fs::write(&path, "shell intermediate\n").unwrap();
    record.capture(&path);
    fs::write(&path, "one\ntwo\n").unwrap();
    record.finish().await;
    assert!(store.summary("restored").is_none());

    let shared = "shared\n".repeat(10);
    fs::write(&path, format!("{shared}old\n")).unwrap();
    let record = start(root, &store, "renamed");
    record.before_tools().await;
    record.capture(&path);
    fs::write(&path, format!("{shared}changed\n")).unwrap();
    fs::rename(&path, root.join("renamed.txt")).unwrap();
    record.finish().await;
    let summary = store.summary("renamed").unwrap();
    assert_eq!(summary.total, 1, "a rename must not add a second deletion");
    assert_eq!(summary.files[0].display, "renamed.txt");
}

#[tokio::test]
async fn review_empty_file_and_newline_changes_survive_zero_line_counts() {
    for git_workspace in [false, true] {
        let dir = if git_workspace {
            repository()
        } else {
            tempdir()
        };
        let root = dir.path();
        if git_workspace {
            fs::write(root.join(".gitignore"), "captured.txt\n").unwrap();
        }
        let store = Arc::default();
        let path = root.join("captured.txt");
        for (id, before, after) in [
            ("create", None, Some("")),
            ("delete", Some(""), None),
            ("newline", Some("text"), Some("text\n")),
        ] {
            if let Some(before) = before {
                fs::write(&path, before).unwrap();
            }
            let record = start(root, &store, id);
            record.before_tools().await;
            record.capture(&path);
            match after {
                Some(after) => fs::write(&path, after).unwrap(),
                None => fs::remove_file(&path).unwrap(),
            }
            record.finish().await;
            let summary = store.summary(id).unwrap();
            assert_eq!(summary.total, 1, "{id}, Git={git_workspace}");
            assert_eq!((summary.added, summary.deleted), (0, 0));
        }
    }
}

#[tokio::test]
async fn review_nested_repository_contents_do_not_leak_into_parent_changes() {
    let dir = repository();
    let nested = dir.path().join("nested");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    let path = nested.join("nested.txt");
    fs::write(&path, "before\n").unwrap();
    git(&nested, &["add", "."]);
    git(
        &nested,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "initial nested",
        ],
    );
    let store = Arc::default();
    for staged in [false, true] {
        if staged {
            git(dir.path(), &["add", "nested"]);
        }
        fs::write(&path, "before\n").unwrap();
        let id = format!("nested-{staged}");
        let record = start(dir.path(), &store, &id);
        record.before_tools().await;
        record.capture(&path);
        fs::write(&path, "after\n").unwrap();
        fs::write(dir.path().join("tracked.txt"), format!("outer-{staged}\n")).unwrap();
        record.finish().await;
        let summary = store.summary(&id).unwrap();
        assert_eq!(summary.total, 1);
        assert_eq!(summary.files[0].display, "tracked.txt");
    }
}

#[tokio::test]
async fn private_index_does_not_adopt_later_force_added_ignored_files() {
    let dir = repository();
    let root = dir.path();
    fs::write(root.join(".gitignore"), "*.generated\n").unwrap();
    let store = Arc::default();
    let record = start(root, &store, "force-added");
    record.before_tools().await;
    fs::write(root.join("new.generated"), "created\n").unwrap();
    git(root, &["add", "-f", "new.generated"]);
    let metadata = raw::git_files(root);
    record.finish().await;
    assert!(store.summary("force-added").is_none());
    assert_eq!(raw::git_files(root), metadata);
}

#[tokio::test]
async fn ignore_and_untrack_changes_do_not_report_unchanged_files_as_deleted() {
    for tracked in [false, true] {
        let dir = repository();
        let root = dir.path();
        fs::write(root.join("generated.log"), "unchanged\n").unwrap();
        if tracked {
            git(root, &["add", "generated.log"]);
        }
        let store = Arc::default();
        let record = start(root, &store, "ignored");
        record.before_tools().await;
        fs::write(root.join(".gitignore"), "generated.log\n").unwrap();
        if tracked {
            git(root, &["rm", "--cached", "generated.log"]);
        }
        let index = fs::read(root.join(".git/index")).unwrap();
        record.finish().await;
        let summary = store.summary("ignored").unwrap();
        assert_eq!(summary.total, 1);
        assert_eq!(summary.files[0].display, ".gitignore");
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    }
}

#[tokio::test]
async fn private_index_honors_git_assume_unchanged_and_skip_worktree_flags() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let dir = repository();
        git(dir.path(), &["update-index", flag, "tracked.txt"]);
        let metadata = raw::git_files(dir.path());
        let store = Arc::default();
        let record = start(dir.path(), &store, "flagged");
        record.before_tools().await;
        record.capture(&dir.path().join("tracked.txt"));
        fs::write(dir.path().join("tracked.txt"), "changed\n").unwrap();
        record.finish().await;
        assert!(store.summary("flagged").is_none());
        assert_eq!(raw::git_files(dir.path()), metadata);
    }
}

#[tokio::test]
async fn newly_ignored_restored_file_keeps_its_attempt_baseline() {
    let dir = repository();
    let root = dir.path();
    let path = root.join("generated.log");
    fs::write(&path, "original\n").unwrap();
    let store = Arc::default();
    let record = start(root, &store, "restored");
    record.before_tools().await;
    fs::write(&path, "middle\n").unwrap();
    record.capture(&path);
    fs::write(&path, "original\n").unwrap();
    fs::write(root.join(".gitignore"), "generated.log\n").unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    record.finish().await;
    let summary = store.summary("restored").unwrap();
    assert_eq!(summary.total, 1);
    assert_eq!(summary.files[0].display, ".gitignore");
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
}

#[tokio::test]
async fn ignored_rename_source_is_also_listed_from_its_uncovered_capture() {
    let dir = repository();
    let root = dir.path();
    let original = "shared line\n".repeat(10) + "before\n";
    let path = root.join("old.txt");
    fs::write(&path, original).unwrap();
    git(root, &["add", "old.txt"]);
    let store = Arc::default();
    let record = start(root, &store, "renamed");
    record.before_tools().await;
    record.capture(&path);
    fs::write(&path, "shared line\n".repeat(10) + "after\n").unwrap();
    git(root, &["mv", "old.txt", "new.txt"]);
    fs::write(root.join(".gitignore"), "old.txt\n").unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    record.finish().await;
    let summary = store.summary("renamed").unwrap();
    assert_eq!(summary.total, 3);
    assert_eq!(
        summary
            .files
            .iter()
            .map(|file| file.display.as_str())
            .collect::<Vec<_>>(),
        [".gitignore", "new.txt", "old.txt"]
    );
    assert_eq!((summary.added, summary.deleted), (2, 12));
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
}

#[tokio::test]
async fn absent_sparse_entries_do_not_become_physical_deletions() {
    let dir = repository();
    let root = dir.path();
    git(root, &["update-index", "--skip-worktree", "tracked.txt"]);
    fs::remove_file(root.join("tracked.txt")).unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    let store = Arc::default();
    let record = start(root, &store, "sparse");
    record.before_tools().await;
    fs::write(root.join("new.txt"), "created\n").unwrap();
    record.finish().await;
    let summary = store.summary("sparse").unwrap();
    assert_eq!(summary.total, 1);
    assert_eq!(summary.files[0].display, "new.txt");
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
}

#[tokio::test]
async fn sparse_checkout_honors_git_coverage_even_for_materialized_excluded_files() {
    let dir = repository();
    let root = dir.path();
    fs::create_dir(root.join("excluded")).unwrap();
    for name in ["edited.txt", "absent.txt"] {
        fs::write(root.join("excluded").join(name), "before\n").unwrap();
    }
    git(root, &["add", "."]);
    git(
        root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "sparse fixture",
        ],
    );
    git(root, &["sparse-checkout", "set", "included"]);
    assert!(!root.join("excluded/absent.txt").exists());
    fs::create_dir_all(root.join("excluded")).unwrap();
    let path = root.join("excluded/edited.txt");
    fs::write(&path, "before\n").unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    let store = Arc::default();
    let record = start(root, &store, "sparse-checkout");
    record.before_tools().await;
    record.capture(&path);
    fs::write(&path, "after\n").unwrap();
    record.finish().await;
    assert!(store.summary("sparse-checkout").is_none());
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
}

#[tokio::test]
async fn review_non_regular_capture_does_not_discard_other_file_changes() {
    let dir = tempdir();
    let store = Arc::default();
    let path = dir.path().join("becomes-directory");
    let kept = dir.path().join("kept.txt");
    fs::write(&path, "before\n").unwrap();
    fs::write(&kept, "before\n").unwrap();
    let record = start(dir.path(), &store, "directory");
    record.before_tools().await;
    record.capture(&path);
    record.capture(&kept);
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(&kept, "after\n").unwrap();
    record.finish().await;
    let summary = store.summary("directory").unwrap();
    assert_eq!(summary.total, 1);
    assert_eq!(summary.files[0].display, "kept.txt");
}

async fn blocked_recording(
    cwd: &Path,
) -> (Arc<ChangeRecording>, tokio::sync::oneshot::Receiver<()>) {
    let record = start(cwd, &Arc::default(), "blocked");
    let (started, waiting) = tokio::sync::oneshot::channel();
    let (alive, dropped) = tokio::sync::oneshot::channel();
    let task = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
        let _ = started.send(());
        let result = std::future::pending::<Result<Option<Baseline>, String>>().await;
        drop(alive);
        result
    }));
    *record.task.lock().await = Some(task);
    waiting.await.unwrap();
    (record, dropped)
}

#[tokio::test]
async fn review_cancelled_and_dropped_recordings_abort_their_baseline() {
    let dir = tempdir();
    for mode in ["cancelled", "dropped"] {
        let (record, dropped) = blocked_recording(dir.path()).await;
        if mode == "cancelled" {
            // Poll the real pre-tool wait, then drop it as the Agent's
            // cancellation select does before any executor can start.
            let wait = record.before_tools();
            tokio::pin!(wait);
            tokio::select! {
                biased;
                () = &mut wait => panic!("baseline is deliberately blocked"),
                () = tokio::task::yield_now() => {}
            }
        }
        if mode != "dropped" {
            record.cancellation.cancel();
            tokio::time::timeout(std::time::Duration::from_secs(1), record.finish())
                .await
                .expect("an unused baseline must not delay the terminal");
        }
        drop(record);
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), dropped)
                .await
                .expect("baseline task must be aborted")
                .is_err()
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn review_fifo_endpoints_never_block_other_file_changes() {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = tempdir();
    let store = Arc::default();
    let path = dir.path().join("becomes-fifo");
    let kept = dir.path().join("kept.txt");
    fs::write(&path, "before\n").unwrap();
    fs::write(&kept, "before\n").unwrap();
    let record = start(dir.path(), &store, "fifo");
    record.before_tools().await;
    record.capture(&path);
    record.capture(&kept);
    fs::remove_file(&path).unwrap();
    nix::unistd::mkfifo(
        &path,
        nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
    )
    .unwrap();
    fs::write(&kept, "after\n").unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(1), record.finish()).await;
    if result.is_err() {
        // Release an incorrectly blocking read too, so a failing regression
        // cannot leave the test runtime waiting on its blocking worker.
        let _ = fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path);
    }
    result.expect("a non-regular endpoint must not block completion");
    let summary = store.summary("fifo").unwrap();
    assert_eq!(summary.total, 1);
    assert_eq!(summary.files[0].display, "kept.txt");
}

#[tokio::test]
async fn review_supervised_git_treats_quoted_newline_paths_as_data() {
    let dir = repository();
    let root = dir.path();
    fs::write(root.join(".gitignore"), "*.txt\n").unwrap();
    let name = "captured'\n$(touch injected).txt";
    let path = root.join(name);
    fs::write(&path, "before\n").unwrap();
    let store = Arc::default();
    let record = start(root, &store, "quoted");
    record.before_tools().await;
    record.capture(&path);
    fs::write(&path, "after\n").unwrap();
    record.finish().await;
    let summary = store.summary("quoted").unwrap();
    assert_eq!(summary.total, 1);
    assert_eq!(summary.files[0].display, name);
    assert!(!root.join("injected").exists());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn cancellation_interrupts_a_blocked_git_configuration_read() {
    let dir = repository();
    let root = dir.path();
    let fifo = root.join(".git/held-config");
    nix::unistd::mkfifo(
        &fifo,
        nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
    )
    .unwrap();
    git(root, &["config", "include.path", fifo.to_str().unwrap()]);
    let store = Arc::default();
    let record = start(root, &store, "config-fifo");
    tokio::task::yield_now().await;
    record.cancellation.cancel();
    tokio::time::timeout(std::time::Duration::from_secs(1), record.finish())
        .await
        .unwrap();
    assert!(store.summary("config-fifo").is_none());
}

async fn ignored_existing_file_entering_git_preserves_before(force_add: bool) {
    let dir = repository();
    let root = dir.path();
    let store = Arc::default();
    let path = root.join("config.txt");
    fs::write(root.join(".gitignore"), "config.txt\n").unwrap();
    fs::write(&path, "unchanged\nold\n").unwrap();
    let record = start(root, &store, "visible");
    record.before_tools().await;
    record.capture(&path);
    fs::write(&path, "unchanged\nnew\n").unwrap();
    if force_add {
        git(root, &["add", "-f", "config.txt"]);
    } else {
        fs::write(root.join(".gitignore"), "").unwrap();
    }
    let index = fs::read(root.join(".git/index")).unwrap();
    record.finish().await;
    let summary = store.summary("visible").unwrap();
    let position = summary
        .files
        .iter()
        .position(|file| file.display == "config.txt")
        .unwrap();
    let file = &summary.files[position];
    assert_eq!(
        (file.added, file.deleted),
        if force_add { (1, 1) } else { (2, 0) }
    );
    let comparison = store
        .comparison("visible", position)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        comparison.hunks[0].old_text,
        if force_add { "unchanged\nold\n" } else { "" }
    );
    assert_eq!(comparison.hunks[0].new_text, "unchanged\nnew\n");
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
}

#[tokio::test]
async fn unignored_file_uses_the_snapshot_addition_over_its_capture() {
    ignored_existing_file_entering_git_preserves_before(false).await;
}

#[tokio::test]
async fn ignored_existing_file_force_added_after_edit_keeps_its_original_contents() {
    ignored_existing_file_entering_git_preserves_before(true).await;
}

#[tokio::test]
async fn restored_ignored_file_entering_git_has_no_fabricated_addition() {
    let dir = repository();
    let root = dir.path();
    let store = Arc::default();
    let path = root.join("config.txt");
    fs::write(root.join(".gitignore"), "config.txt\n").unwrap();
    fs::write(&path, "unchanged\n").unwrap();
    let record = start(root, &store, "restored");
    record.before_tools().await;
    record.capture(&path);
    fs::write(&path, "intermediate\n").unwrap();
    fs::write(&path, "unchanged\n").unwrap();
    git(root, &["add", "-f", "config.txt"]);
    record.finish().await;
    assert!(store.summary("restored").is_none());
}

#[tokio::test]
async fn git_rename_wins_over_an_existing_ignored_destination_capture() {
    for oversized in [false, true] {
        let dir = repository();
        let root = dir.path();
        let store = Arc::default();
        let source = root.join("source.txt");
        let destination = root.join("config.txt");
        fs::write(root.join(".gitignore"), "config.txt\n").unwrap();
        fs::write(&source, "unchanged\nnew\n").unwrap();
        git(root, &["add", "source.txt", ".gitignore"]);
        fs::write(
            &destination,
            if oversized {
                vec![b'a'; capture::MAX_FILE_BYTES + 1]
            } else {
                b"unchanged\nold\n".to_vec()
            },
        )
        .unwrap();
        let record = start(root, &store, "false-rename");
        record.before_tools().await;
        record.capture(&destination);
        fs::write(&destination, "unchanged\nnew\n").unwrap();
        fs::remove_file(&source).unwrap();
        fs::write(root.join(".gitignore"), "").unwrap();
        let index = fs::read(root.join(".git/index")).unwrap();
        record.finish().await;
        let summary = store.summary("false-rename").unwrap();
        assert_eq!(
            summary.total, 2,
            "Git's rename pairs the two snapshot endpoints"
        );
        let destination_index = summary
            .files
            .iter()
            .position(|file| file.display == "config.txt")
            .unwrap();
        let file = &summary.files[destination_index];
        assert_eq!((file.added, file.deleted), (0, 0));
        assert!(!file.oversized);
        let comparison = store
            .comparison("false-rename", destination_index)
            .await
            .unwrap()
            .unwrap();
        assert!(comparison.hunks.is_empty() && !comparison.oversized);
        assert!(
            !summary
                .files
                .iter()
                .any(|file| file.display == "source.txt")
        );
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    }
}

#[tokio::test]
async fn missing_destination_capture_does_not_split_a_real_git_rename() {
    let dir = repository();
    let root = dir.path();
    let store = Arc::default();
    let destination = root.join("renamed.txt");
    let record = start(root, &store, "real-rename");
    record.before_tools().await;
    record.capture(&destination);
    fs::rename(root.join("tracked.txt"), &destination).unwrap();
    record.finish().await;
    let summary = store.summary("real-rename").unwrap();
    assert_eq!(summary.total, 1);
    assert_eq!(summary.files[0].display, "renamed.txt");
    assert_eq!((summary.added, summary.deleted), (0, 0));
    let comparison = store.comparison("real-rename", 0).await.unwrap().unwrap();
    assert_eq!(
        comparison.hunks,
        [] as [rustx_execution_protocol::changes::ComparisonHunk; 0]
    );
}

#[tokio::test]
async fn newly_created_nested_repository_captures_stay_with_the_nested_owner() {
    let dir = repository();
    let root = dir.path();
    let store = Arc::default();
    let record = start(root, &store, "new-nested");
    record.before_tools().await;
    let nested = root.join("nested");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    let child = nested.join("child.txt");
    fs::write(&child, "before\n").unwrap();
    git(&nested, &["add", "child.txt"]);
    git(
        &nested,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "nested initial",
        ],
    );
    record.capture(&child);
    fs::write(&child, "after\n").unwrap();
    fs::write(root.join("tracked.txt"), "outer change\n").unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    let nested_index = fs::read(nested.join(".git/index")).unwrap();
    record.finish().await;
    let summary = store.summary("new-nested").unwrap();
    assert_eq!(
        summary
            .files
            .iter()
            .map(|file| file.display.as_str())
            .collect::<Vec<_>>(),
        ["nested", "tracked.txt"]
    );
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(nested.join(".git/index")).unwrap(), nested_index);
}

#[cfg(unix)]
#[test]
fn temporary_root_aliases_match_resolved_mutation_paths() {
    let dir = tempdir();
    let physical = dir.path().join("physical");
    let alias = dir.path().join("alias");
    fs::create_dir(&physical).unwrap();
    std::os::unix::fs::symlink(&physical, &alias).unwrap();
    // A new file need not exist: Write resolves its deepest existing parent.
    let resolved = physical.join("not-created-yet.txt");
    assert!(is_temporary_path(&resolved, &physical));
    assert!(is_temporary_path(&resolved, &alias));
    assert!(!is_temporary_path(&dir.path().join("outside.txt"), &alias));
}

#[tokio::test]
async fn external_temporary_edits_are_excluded_while_workspace_files_are_kept() {
    let dir = tempdir();
    let workspace = dir.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let local = workspace.join("kept.txt");
    let external = dir.path().join("temporary.txt");
    for path in [&local, &external] {
        fs::write(path, "before\n").unwrap();
    }
    let store = Arc::default();
    let record = start(&workspace, &store, "temporary-output");
    record.before_tools().await;
    for path in [&local, &external] {
        record.capture(path);
        fs::write(path, "after\n").unwrap();
    }
    record.finish().await;
    let summary = store.summary("temporary-output").unwrap();
    assert_eq!(summary.total, 1);
    assert_eq!(summary.files[0].display, "kept.txt");
    assert_eq!((summary.added, summary.deleted), (1, 1));
}

#[test]
fn escaped_manifest_pages_obey_the_exact_serialized_byte_budget() {
    use rustx_execution_protocol::changes::CHANGE_PAGE_BYTES;
    let dir = tempdir();
    let row = ChangedFile {
        path: "/x".into(),
        display: "\"\n".repeat(8_000),
        added: 1,
        deleted: 0,
        binary: false,
        oversized: false,
    };
    let two = ChangesSummary {
        offset: 0,
        previous_offset: None,
        next_offset: None,
        total: 2,
        added: 2,
        deleted: 0,
        files: vec![row.clone(), row.clone()],
    };
    let spare = CHANGE_PAGE_BYTES - serde_json::to_vec(&two).unwrap().len();
    for extra in [spare - 1, spare, spare + 1] {
        let mut second = row.clone();
        second.display.push_str(&"x".repeat(extra));
        let manifest = Manifest::write(
            dir.path(),
            [row.clone(), second.clone()]
                .into_iter()
                .map(|file| {
                    (
                        file,
                        FileSource::Captured(Capture::Missing, Capture::Missing),
                    )
                })
                .collect(),
        )
        .unwrap();
        let page = manifest.page(0).unwrap();
        if extra <= spare {
            assert_eq!(page.next_offset, None);
            assert_eq!(
                serde_json::to_vec(&page).unwrap().len(),
                CHANGE_PAGE_BYTES - spare + extra
            );
        } else {
            assert_eq!(page.next_offset, Some(1));
            let tail = manifest.page(1).unwrap();
            assert_eq!(tail.previous_offset, Some(0));
            assert_eq!(tail.files, [second]);
        }
    }
}

#[tokio::test]
async fn explicit_capture_keeps_the_501st_file_and_releases_its_snapshot() {
    let dir = tempdir();
    let store = Arc::default();
    let record = start(dir.path(), &store, "long-paths");
    record.before_tools().await;
    for index in 0..501 {
        let path = dir
            .path()
            .join(format!("{index:03}-{}.txt", "x".repeat(180)));
        record.capture(&path);
        fs::write(path, "created\n").unwrap();
    }
    record.finish().await;
    let summary = store.summary("long-paths").unwrap();
    assert_eq!(summary.total, 501);
    assert_eq!((summary.added, summary.deleted), (501, 0));
    assert_ne!(summary.files, [] as [ChangedFile; 0]);
    assert_eq!(summary.next_offset, Some(32));
    let page = store.page("long-paths", 480).unwrap().unwrap();
    assert_eq!(page.files.len(), 21);
    assert_eq!(page.next_offset, None);
    assert!(page.files[20].display.starts_with("500-"));
    fs::remove_file(&page.files[20].path).unwrap();
    let comparison = store.comparison("long-paths", 500).await.unwrap().unwrap();
    assert_eq!(comparison.hunks[0].new_text, "created\n");
    store.release("long-paths");
    assert!(store.page("long-paths", 480).unwrap().is_none());
    assert!(store.comparison("long-paths", 500).await.unwrap().is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn aliased_temporary_root_inside_repository_never_snapshots_private_storage() {
    let dir = repository();
    let root = dir.path();
    let physical = root.join("snapshots");
    let alias = root.join("scratch-alias");
    fs::create_dir(&physical).unwrap();
    std::os::unix::fs::symlink(&physical, &alias).unwrap();
    // The production constructor uses this exact helper with env::temp_dir().
    // Supplying an alias here reproduces macOS without mutating global env.
    let scratch = Arc::new(create_snapshot_directory(&alias).unwrap());
    assert!(scratch.path().starts_with(&physical));
    assert_eq!(scratch.path(), scratch.path().canonicalize().unwrap());
    fs::write(
        scratch.path().join("private-marker"),
        "never a user change\n",
    )
    .unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    let objects = git(root, &["count-objects", "-v"]);
    let repo = Repository::locate(
        root,
        Arc::new(OnceLock::from(Arc::clone(&scratch))),
        ProcessSignal::new(),
    )
    .await
    .unwrap()
    .unwrap();
    let before = repo.snapshot().await.unwrap();
    fs::write(root.join("tracked.txt"), "real user change\n").unwrap();
    let after = repo.snapshot().await.unwrap();
    for tree in [&before, &after] {
        assert_eq!(
            snapshot_paths(root, scratch.path(), tree),
            "scratch-alias\ntracked.txt\n"
        );
    }
    let changes = repo.changes(&before, &after).await.unwrap();
    assert_eq!(
        changes.keys().map(String::as_str).collect::<Vec<_>>(),
        ["tracked.txt"]
    );
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(git(root, &["count-objects", "-v"]), objects);
}

#[tokio::test]
async fn interleaved_recorders_exclude_peer_storage_and_keep_temporary_parent_user_edits() {
    let dir = repository();
    let root = dir.path();
    let temporary_root = root.join("snapshots");
    let ordinary = temporary_root.join("rustx-changes-user/note.txt");
    let ignored = temporary_root.join("ignored.txt");
    fs::create_dir_all(ordinary.parent().unwrap()).unwrap();
    for path in [&ordinary, &ignored] {
        fs::write(path, "unchanged\nbefore\n").unwrap();
    }
    fs::write(root.join(".gitignore"), "snapshots/ignored.txt\n").unwrap();
    git(root, &["add", "-f", "snapshots/ignored.txt"]);
    let initial_index = fs::read(root.join(".git/index")).unwrap();
    let expected_paths =
        ".gitignore\nsnapshots/ignored.txt\nsnapshots/rustx-changes-user/note.txt\ntracked.txt\n";

    let scratch_a = Arc::new(create_snapshot_directory(&temporary_root).unwrap());
    fs::write(scratch_a.path().join("private-a"), "private A\n").unwrap();
    let a = Repository::locate(
        root,
        Arc::new(OnceLock::from(Arc::clone(&scratch_a))),
        ProcessSignal::new(),
    )
    .await
    .unwrap()
    .unwrap();
    let before = a.snapshot().await.unwrap();
    assert_eq!(
        snapshot_paths(root, scratch_a.path(), &before),
        expected_paths
    );

    // A's baseline predates B's storage. B must not capture A, and A's final
    // snapshot must not report B's index, objects or captures as user edits.
    let scratch_b = Arc::new(create_snapshot_directory(&temporary_root).unwrap());
    let private_b = scratch_b.path().join("private-b");
    fs::write(&private_b, "private B\n").unwrap();
    let b = Repository::locate(
        root,
        Arc::new(OnceLock::from(Arc::clone(&scratch_b))),
        ProcessSignal::new(),
    )
    .await
    .unwrap()
    .unwrap();
    let b_before = b.snapshot().await.unwrap();
    assert_eq!(
        snapshot_paths(root, scratch_b.path(), &b_before),
        expected_paths
    );
    assert_eq!(b_before, before);
    let after = a.snapshot().await.unwrap();
    assert_eq!(after, before);
    assert!(a.changes(&before, &after).await.unwrap().is_empty());
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), initial_index);

    // A normal sibling with a rustx-changes-* name and a force-tracked ignored
    // sibling remain user files; excluding TMPDIR or a name glob would lose them.
    for path in [&ordinary, &ignored] {
        fs::write(path, "unchanged\nafter\n").unwrap();
    }
    for recorder in [&a, &b] {
        let after = recorder.snapshot().await.unwrap();
        let changes = recorder.changes(&before, &after).await.unwrap();
        assert_eq!(
            changes.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "snapshots/ignored.txt",
                "snapshots/rustx-changes-user/note.txt"
            ]
        );
        for change in changes.values() {
            assert_eq!((change.added, change.deleted), (1, 1));
        }
    }
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), initial_index);
}

#[cfg(unix)]
#[test]
fn snapshot_storage_rejects_unowned_or_unsafe_namespaces_without_changing_them() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    for case in [
        "missing owner",
        "invalid owner",
        "shared root",
        "shared owner",
        "symlink root",
        "symlink owner",
    ] {
        let temporary_root = tempdir();
        let seed = create_snapshot_directory(temporary_root.path()).unwrap();
        let root = seed.root().to_owned();
        let marker = root.join(".owner");
        drop(seed);
        fs::write(root.join("user-file"), "keep this content\n").unwrap();
        match case {
            "missing owner" => fs::remove_file(&marker).unwrap(),
            "invalid owner" => fs::write(&marker, "user-owned namespace\n").unwrap(),
            "shared root" => fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap(),
            "shared owner" => {
                fs::set_permissions(&marker, fs::Permissions::from_mode(0o644)).unwrap();
            }
            "symlink root" => {
                let destination = temporary_root.path().join("user-owned-directory");
                fs::rename(&root, &destination).unwrap();
                symlink(destination, &root).unwrap();
            }
            "symlink owner" => {
                let destination = root.join("original-owner");
                fs::rename(&marker, &destination).unwrap();
                symlink(destination, &marker).unwrap();
            }
            _ => unreachable!(),
        }
        let identity = |path: &Path| {
            fs::symlink_metadata(path)
                .ok()
                .map(|metadata| (metadata.ino(), metadata.mode()))
        };
        let entries = || {
            let mut names = fs::read_dir(&root)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<Vec<_>>();
            names.sort();
            names
        };
        let original_root = identity(&root);
        let original_marker = identity(&marker);
        let original_owner = fs::read(&marker).ok();
        let original_entries = entries();

        assert!(
            create_snapshot_directory(temporary_root.path()).is_err(),
            "accepted {case}"
        );
        assert_eq!(identity(&root), original_root, "changed root for {case}");
        assert_eq!(
            identity(&marker),
            original_marker,
            "changed marker for {case}"
        );
        assert_eq!(
            fs::read(&marker).ok(),
            original_owner,
            "changed owner for {case}"
        );
        assert_eq!(entries(), original_entries, "added files for {case}");
        assert_eq!(
            fs::read(root.join("user-file")).unwrap(),
            b"keep this content\n"
        );
    }
}

#[test]
fn snapshot_storage_shares_only_the_namespace_and_reclaims_attempt_directories() {
    let temporary_root = tempdir();
    let first = create_snapshot_directory(temporary_root.path()).unwrap();
    let second = create_snapshot_directory(temporary_root.path()).unwrap();
    let root = first.root().to_owned();
    let first_path = first.path().to_owned();
    let second_path = second.path().to_owned();
    let owner = fs::read(root.join(".owner")).unwrap();
    assert_eq!(second.root(), root);
    assert_ne!(first_path, second_path);
    assert!(first.contains(&second_path));
    assert!(second.contains(&first_path));
    fs::write(first_path.join("capture"), "first\n").unwrap();
    fs::write(second_path.join("capture"), "second\n").unwrap();

    drop(first);
    assert!(!first_path.exists());
    assert_eq!(fs::read(second_path.join("capture")).unwrap(), b"second\n");
    assert_eq!(fs::read(root.join(".owner")).unwrap(), owner);
    drop(second);
    assert!(!second_path.exists());
    assert_eq!(
        fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>(),
        [std::ffi::OsString::from(".owner")]
    );
    let next = create_snapshot_directory(temporary_root.path()).unwrap();
    assert_eq!(
        next.root(),
        root,
        "later attempts reuse the same exact namespace"
    );
}

#[tokio::test]
async fn repository_absence_is_cached_for_the_runtime() {
    let dir = tempdir();
    let store = Arc::default();
    let first = start(dir.path(), &store, "no-repository");
    first.finish().await;
    git(dir.path(), &["init", "-q"]);
    let second = start(dir.path(), &store, "initialized-later");
    second.before_tools().await;
    assert!(second.baseline.lock().unwrap().is_none());
    assert!(second.directory.get().is_none());
    let path = dir.path().join("captured.txt");
    second.capture(&path);
    fs::write(&path, "captured\n").unwrap();
    second.finish().await;
    assert_eq!(store.summary("initialized-later").unwrap().total, 1);
}

#[test]
fn repository_discovery_respects_worktrees_bare_markers_and_config_changes() {
    let repo = repository();
    let dir = tempdir();
    let worktree = dir.path().join("worktree");
    assert!(!git::may_have_repository(dir.path()));
    git(
        repo.path(),
        &["worktree", "add", "--detach", worktree.to_str().unwrap()],
    );
    assert!(git::may_have_repository(&worktree));
    git(
        &worktree,
        &["config", "core.worktree", worktree.to_str().unwrap()],
    );
    assert!(git::may_have_repository(&worktree));
    git(&worktree, &["config", "--unset", "core.worktree"]);
    git(
        repo.path(),
        &["worktree", "remove", "--force", worktree.to_str().unwrap()],
    );
    fs::create_dir(&worktree).unwrap();
    assert!(!git::may_have_repository(&worktree));
    fs::write(worktree.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    assert!(git::may_have_repository(&worktree));
}

#[tokio::test]
async fn non_repository_attempts_without_file_capture_do_not_start_git_or_allocate_scratch() {
    let dir = tempdir();
    let store = Arc::default();
    for turn in 0..64 {
        let record = start(dir.path(), &store, &format!("no-capture-{turn}"));
        assert!(record.directory.get().is_none());
        record.before_tools().await;
        record.finish().await;
        assert!(record.directory.get().is_none());
    }
}
