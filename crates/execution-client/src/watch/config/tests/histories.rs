use super::*;

#[derive(Clone, Copy, Debug)]
enum Action {
    Subscribe(usize),
    Leave(usize),
    Replace,
    Save,
}

#[test]
fn shared_watch_histories_deliver_only_to_live_subscribers() {
    use Action::{Leave, Replace, Save, Subscribe};
    let actions = [
        Subscribe(0),
        Subscribe(1),
        Leave(0),
        Leave(1),
        Replace,
        Save,
    ];
    for first in actions {
        for second in actions {
            for third in actions {
                replay([Subscribe(0), first, second, third, Save]);
            }
        }
    }
}

fn replay(history: [Action; 5]) {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let root = PackageDirectory::open(&workspace).unwrap();
    let folder = workspace.join(".agents/skills");
    fs::create_dir_all(&folder).unwrap();
    let rig = RecordingRig::create();
    let watcher = &rig.watcher;
    let contexts = [context("a", 1), context("b", 1)];
    let mut live = HashSet::new();
    for action in history {
        let changed = match action {
            Action::Subscribe(i) => {
                let ctx = contexts[i].clone();
                assert_eq!(
                    watcher.sync(
                        ctx.clone(),
                        &root,
                        &workspace,
                        &[spec(".agents/skills", true)]
                    ),
                    ConfigWatchReply::Synced { complete: true },
                    "{history:?}"
                );
                live.insert(ctx);
                None
            }
            Action::Leave(i) => {
                watcher.unsubscribe(&contexts[i]);
                live.remove(&contexts[i]);
                None
            }
            Action::Replace => {
                fs::remove_dir_all(&folder).unwrap();
                fs::create_dir(&folder).unwrap();
                watcher.handle_event_for_test(Ok(Event::new(EventKind::Modify(ModifyKind::Name(
                    RenameMode::To,
                )))
                .add_path(folder.clone())));
                Some(PathBuf::from(".agents/skills"))
            }
            Action::Save => {
                let file = folder.join("SKILL.md");
                fs::write(folder.join("draft"), b"updated").unwrap();
                fs::rename(folder.join("draft"), &file).unwrap();
                watcher.handle_event_for_test(Ok(Event::new(EventKind::Modify(ModifyKind::Name(
                    RenameMode::To,
                )))
                .add_path(file)));
                Some(PathBuf::from(".agents/skills/SKILL.md"))
            }
        };
        let expected = if live.is_empty() {
            HashMap::new()
        } else {
            HashMap::from([(folder.clone(), RecursiveMode::Recursive)])
        };
        assert_eq!(*rig.active_watches.lock().unwrap(), expected, "{history:?}");
        let ready = watcher.take_ready_contexts();
        assert_eq!(
            ready.len(),
            if changed.is_some() { live.len() } else { 0 },
            "{history:?}"
        );
        for ctx in &contexts {
            let mut batch = ConfigWatchBatch::default();
            if live.contains(ctx)
                && let Some(path) = &changed
            {
                assert!(ready.contains(ctx), "{history:?}");
                batch.changed_paths.push(path.clone());
            }
            assert_eq!(
                watcher.drain(ctx),
                ConfigWatchReply::Drained(batch),
                "{history:?}"
            );
        }
    }
}
