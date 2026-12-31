    #[test]
    fn witness_682() {
        struct Partial(PathBuf, Arc<Mutex<HashSet<PathBuf>>>);
        impl WatchBackend for Partial {
            fn watch(&mut self, path: &Path, _: RecursiveMode) -> notify::Result<()> {
                self.1.lock().unwrap().insert(path.to_owned());
                if path == self.0 {
                    return Err(notify::Error::generic("partial registration"));
                }
                Ok(())
            }
            fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
                self.1.lock().unwrap().retain(|entry| !entry.starts_with(path));
                Ok(())
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let parent = base.join("tree");
        let leaf = parent.join("leaf");
        fs::create_dir_all(&leaf).unwrap();
        let root = PackageDirectory::open(&base).unwrap();
        let active = Arc::new(Mutex::new(HashSet::new()));
        let watcher = ConfigWatcher::with_backend_for_test(Box::new(Partial(parent, active.clone())));
        let owner = context("owner", 1);
        assert_eq!(watcher.sync(owner.clone(), &root, &base, &[spec("tree/leaf", true)]),
                   ConfigWatchReply::Synced { complete: true });
        assert!(active.lock().unwrap().contains(&leaf));
        let reply = watcher.sync(context("other", 2), &root, &base, &[spec("tree", true)]);
        let batch = watcher.drain(&owner);
        eprintln!("active={active:?} reply={reply:?} owner={batch:?}");
        assert!(matches!(reply, ConfigWatchReply::Synced { complete: false })
            && *active.lock().unwrap() == HashSet::from([leaf])
            && matches!(batch, ConfigWatchReply::Drained(ConfigWatchBatch { resync_required: true, .. })),
            "rollback violation");
    }
