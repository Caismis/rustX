use super::index::PluginCollection;
use super::loader::{PluginReader, load_descriptor, read_manifest};
use super::manifest::MANIFEST_SCHEMA;
use super::reader::{CollectionAccess, PackageReader, ReadBudget, STANDARD_OPERATIONS};
use super::*;
use rustx_declarations::plugins::{
    PluginBindingKey, PluginRef, PluginRelease, PluginSourceId, PluginSourceScope,
};
use rustx_transcript::runtime::cancellation::CancellationSignal;
use std::{
    cell::RefCell,
    fs, io,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};

const MCP_SCHEMA: &str = "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json";

fn write_manifest(package: &Path, version: Option<&str>) {
    let mut manifest = serde_json::json!({"$schema": MANIFEST_SCHEMA, "name": "cad"});
    if let Some(version) = version {
        manifest["version"] = version.into();
    }
    fs::write(
        package.join("plugin.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
}

fn descriptor(path: &Path) -> PluginDescriptor {
    let signal = CancellationSignal::new();
    let budget = ReadBudget::new(&signal);
    let reader = PackageReader::open(CollectionAccess::Local, path.to_path_buf(), &budget).unwrap();
    let (manifest, diagnostics) = read_manifest(&reader);
    load_descriptor(&reader, manifest.unwrap(), diagnostics)
}

struct ManifestOnly {
    bytes: Vec<u8>,
    reads: RefCell<Vec<PathBuf>>,
}

impl PluginReader for ManifestOnly {
    fn has_file(&self, relative: &Path) -> io::Result<bool> {
        panic!("unexpected file lookup {relative:?}");
    }

    fn file(&self, relative: &Path) -> io::Result<Option<Vec<u8>>> {
        assert_eq!(relative, Path::new("plugin.json"));
        self.reads.borrow_mut().push(relative.to_owned());
        Ok(Some(self.bytes.clone()))
    }
    fn directories(&self, relative: &Path) -> io::Result<Option<Vec<String>>> {
        panic!("unexpected directory read {relative:?}");
    }
    fn frontmatter(&self, relative: &Path) -> io::Result<Option<Vec<u8>>> {
        panic!("unexpected Skill read {relative:?}");
    }
}

#[test]
fn plug641_p1_manifest_failure_stops_component_reads() {
    let root = temp_root();
    let collection = root.path().join(".agents/plugins");
    let package = collection.join("cad");
    fs::create_dir_all(package.join("skills/review")).unwrap();
    fs::write(
        package.join("plugin.json"),
        b"{\"$schema\":\"https://example.org/plugin.json\",\"name\":\"cad\"}",
    )
    .unwrap();
    fs::write(package.join("mcp.json"), "would be invalid too").unwrap();
    let index = PluginIndex::default();
    let catalog = index.observe(
        &PluginCollection {
            path: collection,
            scope: PluginSourceScope::User,
            host_home: root.path(),
            endpoint: None,
        },
        Some("binding"),
        &CancellationSignal::new(),
    );
    let installation = &catalog.installations[&key("cad")];
    assert!(installation.descriptor.is_none());
    assert_eq!(installation.diagnostics.len(), 1);
    assert_eq!(
        installation.diagnostics[0].field.as_deref(),
        Some("$schema")
    );
    let operations =
        STANDARD_OPERATIONS.with(|operations| std::mem::take(&mut *operations.borrow_mut()));
    assert_eq!(operations.last(), Some(&package.join("plugin.json")));
    assert!(
        !operations
            .iter()
            .any(|path| path.ends_with("mcp.json") || path.ends_with("skills"))
    );

    for invalid in [
        serde_json::json!([]),
        serde_json::json!({"$schema":MANIFEST_SCHEMA,"name":"contains--double"}),
        serde_json::json!({"$schema":MANIFEST_SCHEMA,"name":"cad","version":null}),
        serde_json::json!({"$schema":MANIFEST_SCHEMA,"name":"cad","author":{"name":7}}),
        serde_json::json!({"$schema":MANIFEST_SCHEMA,"name":"cad","author":{"extra":"unknown"}}),
    ] {
        let reader = ManifestOnly {
            bytes: serde_json::to_vec(&invalid).unwrap(),
            reads: RefCell::default(),
        };
        let (manifest, diagnostics) = read_manifest(&reader);
        assert!(manifest.is_none());
        assert_eq!(diagnostics[0].boundary, PluginBoundary::Manifest);
        assert_eq!(
            reader.reads.borrow().as_slice(),
            [PathBuf::from("plugin.json")]
        );
    }

    fs::rename(
        package.join("plugin.json"),
        root.path().join("outside.json"),
    )
    .unwrap();
    symlink(
        root.path().join("outside.json"),
        package.join("plugin.json"),
    )
    .unwrap();
    let budget_signal = CancellationSignal::new();
    let budget = ReadBudget::new(&budget_signal);
    let reader = PackageReader::open(CollectionAccess::Local, package, &budget).unwrap();
    assert!(read_manifest(&reader).0.is_none());
}

#[test]
fn plug641_p1_unknown_fields_warn_and_extensions_are_ignored() {
    let root = temp_root();
    let mut manifest = serde_json::json!({
        "$schema":MANIFEST_SCHEMA,"name":"cad.tools","version":"odd release", "homepage":"opaque text", "author":{"email":"not an address"},
        "custom": [1,2], "inline-mcp": {"unsupported":true}, "extensions":{"org.example.unknown":12}
    });
    let path = root.path().join("plugin.json");
    fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let loaded = descriptor(root.path());
    assert_eq!(loaded.manifest.version.as_deref(), Some("odd release"));
    assert_eq!(loaded.manifest.homepage.as_deref(), Some("opaque text"));
    assert_eq!(loaded.skills, []);
    assert_eq!(loaded.servers, []);
    assert_eq!(
        loaded
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == PluginDiagnosticCode::UnknownField)
            .filter_map(|diagnostic| diagnostic.field.as_deref())
            .collect::<std::collections::BTreeSet<_>>(),
        ["custom", "inline-mcp"].into_iter().collect()
    );
    manifest["extensions"] = false.into();
    fs::write(path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    assert!(
        descriptor(root.path())
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == PluginDiagnosticCode::IgnoredExtensions)
    );
}

#[test]
fn plug641_p1_bad_fixed_location_and_bad_entry_preserve_siblings() {
    let root = temp_root();
    let outside = tempfile::tempdir().unwrap();
    write_manifest(root.path(), Some(""));
    symlink(outside.path(), root.path().join("skills")).unwrap();
    let valid = serde_json::json!({"$schema": MCP_SCHEMA,"mcpServers": {
        "tool": {"type":"stdio", "command":"./bin/with space", "args":["../opaque", "${PLUGIN_ROOT}/x"], "cwd":"${PLUGIN_DATA}"},
        "api": {"type":"streamable-http", "url":"http://[::1]:9000/mcp", "headers":{"X-Token":"${PLUGIN_ROOT}"}},
        "deprecated": {"type":"sse", "url":"https://sample.test/mcp"},
        "duplicate": {"type":"streamable-http", "url":"https://sample.test/mcp", "headers":{"X-Token":"redacted-a", "x-token":"redacted-b"}},
        "wrong": {"type":"stdio", "command":"/bin/node", "env":{"PLUGIN_ROOT":"invalid"}},
        "mixed": {"type":"stdio", "command":"node", "url":"https://sample.test"},
        "bad-url": {"type":"streamable-http", "url":"http://127.1/mcp"}
    }});
    fs::write(
        root.path().join("mcp.json"),
        serde_json::to_vec(&valid).unwrap(),
    )
    .unwrap();
    let loaded = descriptor(root.path());
    assert_eq!(loaded.manifest.version.as_deref(), Some(""));
    assert_eq!(loaded.skills, []);
    assert_eq!(
        loaded
            .servers
            .iter()
            .map(|server| server.raw_server.as_str())
            .collect::<Vec<_>>(),
        ["api", "tool"]
    );
    assert!(
        matches!(&loaded.servers[1].transport, PluginMcpTransport::Stdio { args, .. } if args == &["../opaque", "${PLUGIN_ROOT}/x"])
    );
    assert!(
        loaded
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.boundary == PluginBoundary::Skills)
    );
    assert_eq!(
        loaded
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == PluginDiagnosticCode::UnsupportedTransport)
            .count(),
        1
    );
    assert!(!format!("{:?}", loaded.diagnostics).contains("redacted-a"));

    fs::remove_file(root.path().join("skills")).unwrap();
    put_skill(root.path(), "intact", "name: intact\ndescription: good");
    fs::remove_file(root.path().join("mcp.json")).unwrap();
    fs::create_dir(root.path().join("mcp.json")).unwrap();
    let loaded = descriptor(root.path());
    assert_eq!(loaded.skills.len(), 1);
    assert_eq!(loaded.servers, []);
    assert_eq!(loaded.diagnostics[0].boundary, PluginBoundary::Mcp);
    fs::remove_dir(root.path().join("mcp.json")).unwrap();
    fs::write(
        root.path().join("mcp.json"),
        r#"{"$schema":"https://agent-plugins.org/schemas/1.1.0/mcp.schema.json","mcpServers":{}}"#,
    )
    .unwrap();
    let loaded = descriptor(root.path());
    assert_eq!(loaded.skills.len(), 1);
    assert_eq!(loaded.diagnostics[0].boundary, PluginBoundary::Mcp);
}

#[test]
fn plug641_p1_direct_child_only_and_native_tolerance() {
    let root = temp_root();
    write_manifest(root.path(), None);
    put_skill(
        root.path(),
        "valid",
        "name: valid\ndescription: works\nmetadata:\n  value: '7'",
    );
    put_skill(
        root.path(),
        "mismatch",
        "name: tolerated\ndescription: works",
    );
    put_skill(
        root.path(),
        "wrong-type",
        "name: wrong-type\ndescription: works\nmetadata:\n  value: 7",
    );
    put_skill(
        root.path(),
        "parent/nested",
        "name: nested\ndescription: works",
    );
    fs::write(
        root.path().join("skills/SKILL.md"),
        "---\nname: standalone\ndescription: works\n---\n",
    )
    .unwrap();
    fs::create_dir_all(root.path().join("skills/lowercase")).unwrap();
    fs::write(
        root.path().join("skills/lowercase/skill.md"),
        "---\nname: lowercase\ndescription: works\n---\n",
    )
    .unwrap();
    fs::create_dir(root.path().join("skills/linked")).unwrap();
    fs::write(
        root.path().join("definitions.md"),
        "---\nname: linked\ndescription: a contained link\n---\n",
    )
    .unwrap();
    symlink(
        "../../definitions.md",
        root.path().join("skills/linked/SKILL.md"),
    )
    .unwrap();
    fs::create_dir(root.path().join("skills/escape")).unwrap();
    let outside = tempfile::NamedTempFile::new().unwrap();
    symlink(outside.path(), root.path().join("skills/escape/SKILL.md")).unwrap();

    let loaded = descriptor(root.path());
    assert_eq!(
        loaded
            .skills
            .iter()
            .map(|skill| skill.frontmatter.name.as_str())
            .collect::<Vec<_>>(),
        ["linked", "valid"]
    );
    assert!(
        loaded
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.relative_location == "skills/escape/SKILL.md")
    );
    fs::remove_file(root.path().join("skills/SKILL.md")).unwrap();
    let native = crate::skills::SkillDiscovery::with_config(
        crate::skills::SkillDiscoveryConfig::workspace_root(root.path().join("skills")),
    )
    .discover();
    assert!(
        native
            .packages
            .iter()
            .any(|skill| skill.name() == "tolerated")
    );
    assert!(native.packages.iter().any(|skill| skill.name() == "nested"));
    assert!(
        native
            .packages
            .iter()
            .any(|skill| skill.name() == "wrong-type"
                && skill.metadata().get("value") == Some(&7.into()))
    );
}

#[test]
fn plug641_p1_watch_large_or_unreadable_assets_has_zero_asset_reads() {
    let root = temp_root();
    let collection = root.path().join(".agents/plugins");
    let package = collection.join("cad");
    fs::create_dir_all(package.join("scripts/asset-tree")).unwrap();
    let large = package.join("scripts/asset-tree/large");
    fs::File::create(&large)
        .unwrap()
        .set_len(10 * 1024 * 1024 * 1024)
        .unwrap();
    symlink(
        "/inaccessible-outside-package",
        package.join("scripts/unreadable"),
    )
    .unwrap();
    write_manifest(&package, Some("v1"));
    put_skill(&package, "review", "name: review\ndescription: before");
    let index = PluginIndex::default();
    let source = PluginCollection {
        path: collection.clone(),
        scope: PluginSourceScope::User,
        host_home: root.path(),
        endpoint: None,
    };
    let signal = CancellationSignal::new();
    let first = index.observe(&source, Some("session-one"), &signal);
    let cold = STANDARD_OPERATIONS.with(|ops| std::mem::take(&mut *ops.borrow_mut()));
    assert_eq!(
        cold,
        [
            collection.clone(),
            package.join("plugin.json"),
            package.join("skills"),
            package.join("skills/review/SKILL.md"),
            package.join("mcp.json")
        ]
    );
    fs::File::options()
        .write(true)
        .open(large)
        .unwrap()
        .set_len(1024)
        .unwrap();
    put_skill(
        &package,
        "review",
        "name: review\ndescription: edited without a version bump",
    );
    let next = index.observe(&source, Some("session-two"), &signal);
    assert_eq!(first.revision, next.revision);
    let installation = |catalog: &PluginCatalog| {
        catalog.installations[&key("cad")]
            .descriptor
            .as_ref()
            .unwrap()
            .clone()
    };
    assert!(std::sync::Arc::ptr_eq(
        &installation(&first),
        &installation(&next)
    ));
    assert_eq!(
        installation(&next).skills[0].frontmatter.description,
        "before"
    );
    let warm = STANDARD_OPERATIONS.with(|ops| std::mem::take(&mut *ops.borrow_mut()));
    assert_eq!(warm, [collection.clone(), package.join("plugin.json")]);
    let watch = super::local_manifest_watch_paths(&collection);
    assert_eq!(
        watch[&package]
            .as_ref()
            .unwrap()
            .iter()
            .map(|name| name.to_str().unwrap())
            .collect::<Vec<_>>(),
        ["plugin.json"]
    );
    assert!(
        !watch
            .keys()
            .any(|path| path.starts_with(package.join("scripts"))
                || path.starts_with(package.join("skills")))
    );
}

#[test]
fn plug641_p1_versionless_binding_and_force_change_index_once() {
    let root = temp_root();
    let agents = root.path().join(".agents");
    let collection = agents.join("plugins");
    let package = collection.join("cad");
    fs::create_dir_all(&package).unwrap();
    write_manifest(&package, None);
    put_skill(&package, "review", "name: review\ndescription: first");
    let index = PluginIndex::default();
    let source = PluginCollection {
        path: collection,
        scope: PluginSourceScope::User,
        host_home: root.path(),
        endpoint: None,
    };
    let signal = CancellationSignal::new();
    let capture = |index: &PluginIndex, binding| index.observe(&source, Some(binding), &signal);
    let cache_key = |catalog: &PluginCatalog| {
        catalog.installations[&key("cad")]
            .cache_key
            .clone()
            .unwrap()
    };
    let description = |catalog: &PluginCatalog| {
        catalog.installations[&key("cad")]
            .descriptor
            .as_ref()
            .unwrap()
            .skills[0]
            .frontmatter
            .description
            .clone()
    };
    let initial = capture(&index, "first binding");
    put_skill(&package, "review", "name: review\ndescription: new binding");
    let warm = capture(&index, "first binding");
    assert_eq!(cache_key(&initial), cache_key(&warm));
    assert_eq!(description(&warm), "first");
    let fresh = capture(&index, "new binding");
    assert_eq!(description(&fresh), "new binding");
    assert_ne!(cache_key(&warm), cache_key(&fresh));
    assert_eq!(warm.revision, fresh.revision);
    put_skill(&package, "review", "name: review\ndescription: forced");
    let reference = fresh.installations[&key("cad")].reference.as_ref().unwrap();
    let token = force_local_plugin_refresh(&agents, reference, None).unwrap();
    let forced = capture(&index, "new binding");
    assert_ne!(forced.revision, fresh.revision);
    assert_ne!(cache_key(&forced), cache_key(&fresh));
    assert_eq!(cache_key(&forced).refresh.as_deref(), Some(token.as_str()));
    assert_eq!(description(&forced), "forced");
    let restarted = capture(&PluginIndex::default(), "new binding");
    assert_eq!(restarted.revision, forced.revision);
    assert_eq!(cache_key(&restarted), cache_key(&forced));
    write_manifest(&package, Some("not semver"));
    let updated = capture(&index, "new binding");
    assert_ne!(updated.revision, restarted.revision);
    assert!(
        matches!(cache_key(&updated).release, PluginCacheRelease::Declared(version) if version == "not semver")
    );
}

#[test]
fn plugin_scale_observe_watch_decode_and_advance_cross_pages() {
    let root = temp_root();
    let agents = root.path().join(".agents");
    let collection = agents.join(PLUGIN_COLLECTION);
    fs::create_dir_all(&collection).unwrap();
    let source = PluginCollection {
        path: collection.clone(),
        scope: PluginSourceScope::User,
        host_home: root.path(),
        endpoint: None,
    };
    let signal = CancellationSignal::new();
    let index = PluginIndex::default();
    let state_path = agents.join(PLUGIN_REFRESH_STATE);
    let mut revisions = serde_json::Map::new();
    for number in 0..4097 {
        fs::write(collection.join(format!("extra-{number}")), []).unwrap();
    }
    for number in 1..=257 {
        let name = format!("slot-{number:03}");
        let path = collection.join(&name);
        fs::create_dir(&path).unwrap();
        write_manifest(&path, Some("1"));
        if matches!(number, 129 | 257) {
            fs::write(
                &state_path,
                serde_json::to_vec(&serde_json::json!({"revisions": revisions})).unwrap(),
            )
            .unwrap();
            let initial = index.observe_binding(&source, Some("session"), &signal);
            assert!(initial.complete, "{:?}", initial.diagnostics);
            assert_eq!(initial.installations.len(), number);
            let binding = key(&name);
            let reference = initial.installations[&binding].reference.as_ref().unwrap();
            let revision = force_local_plugin_refresh(&agents, reference, None).unwrap();
            let bytes = fs::read(&state_path).unwrap();
            let state = PluginRefreshState::load(
                Some(&bytes),
                &agents,
                super::reader::CollectionAccess::Local,
                &super::reader::ReadBudget::new(
                    &rustx_transcript::runtime::cancellation::CancellationSignal::new(),
                ),
            )
            .unwrap();
            assert_eq!(
                state.history(&binding).unwrap().latest(),
                Some(revision.as_str())
            );
            assert_eq!(
                force_local_plugin_refresh(&agents, reference, None)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::AlreadyExists
            );
            assert_eq!(fs::read(&state_path).unwrap(), bytes);
            let full = index.observe(&source, Some("session"), &signal);
            assert!(full.complete, "{:?}", full.diagnostics);
            assert_ne!(initial.revision, full.revision);
            let watches = super::local_manifest_watch_paths(&collection);
            for (slot, installation) in &full.installations {
                let package = collection.join(slot.as_str());
                assert!(installation.descriptor.is_some());
                assert!(installation.refreshes.latest().is_some());
                assert!(
                    watches[&package]
                        .as_ref()
                        .unwrap()
                        .contains(std::ffi::OsStr::new("plugin.json"))
                );
                assert_eq!(watches[&package], full.watch_paths[&package]);
            }
            assert_eq!(full.installations.len(), number);
            assert_eq!(
                full.installations[&binding]
                    .reference
                    .as_ref()
                    .unwrap()
                    .refresh
                    .as_deref(),
                Some(revision.as_str())
            );
        }
        revisions.insert(
            name,
            serde_json::json!([["b".repeat(64), format!("{number:032x}")]]),
        );
    }
}

#[test]
fn plugin_scale_first_release_keeps_its_refreshed_key_after_65_releases() {
    let root = temp_root();
    let agents = root.path().join(".agents");
    let collection = agents.join(PLUGIN_COLLECTION);
    let path = collection.join("cad");
    fs::create_dir_all(&path).unwrap();
    let source = PluginCollection {
        path: collection,
        scope: PluginSourceScope::User,
        host_home: root.path(),
        endpoint: None,
    };
    let signal = CancellationSignal::new();
    let index = PluginIndex::default();
    let observe = || index.observe_binding(&source, Some("session"), &signal);
    let mut latest = None;
    let mut first = None;
    for version in 1..=65 {
        write_manifest(&path, Some(&version.to_string()));
        let catalog = observe();
        let reference = catalog.installations[&key("cad")]
            .reference
            .as_ref()
            .unwrap();
        let generation = force_local_plugin_refresh(&agents, reference, latest.as_deref()).unwrap();
        if version == 1 {
            first = Some(generation.clone());
        }
        latest = Some(generation);
    }
    let catalog = observe();
    let history = &catalog.installations[&key("cad")].refreshes;
    assert_eq!(
        history
            .lookup("cad", &PluginRelease::Version("1".into()))
            .unwrap(),
        first
    );
    write_manifest(&path, Some("1"));
    let restored = PluginIndex::default().observe_binding(&source, Some("restarted"), &signal);
    let installation = &restored.installations[&key("cad")];
    assert_eq!(installation.cache_key.as_ref().unwrap().refresh, first);
    assert_eq!(installation.refreshes.latest(), latest.as_deref());
    let reference = installation.reference.as_ref().unwrap();
    assert_eq!(
        force_local_plugin_refresh(&agents, reference, first.as_deref())
            .unwrap_err()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    force_local_plugin_refresh(&agents, reference, latest.as_deref()).unwrap();
}

#[test]
fn plug641_review_refresh_prunes_removed_installations() {
    let root = temp_root();
    let agents = root.path().join(".agents");
    let collection = agents.join("plugins");
    fs::create_dir_all(&collection).unwrap();
    for index in 0..130 {
        let binding = key(&format!("plugin-{index}"));
        let path = collection.join(binding.as_str());
        fs::create_dir(&path).unwrap();
        let reference = PluginRef {
            source: PluginSourceId {
                scope: PluginSourceScope::User,
                authority: "fixture".into(),
                binding,
            },
            name: "cad".into(),
            release: PluginRelease::Unversioned,
            refresh: None,
        };
        force_local_plugin_refresh(&agents, &reference, None).unwrap();
        fs::remove_dir(path).unwrap();
    }
    let bytes = fs::read(agents.join(PLUGIN_REFRESH_STATE)).unwrap();
    let document: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let revisions = document["revisions"].as_object().unwrap();
    assert_eq!(revisions.len(), 1);
    assert!(revisions.contains_key("plugin-129"));
}

fn temp_root() -> tempfile::TempDir {
    tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
}

fn key(name: &str) -> PluginBindingKey {
    PluginBindingKey::try_from(name.to_owned()).unwrap()
}

fn put_skill(package: &Path, directory: &str, fields: &str) {
    fs::create_dir_all(package.join("skills").join(directory)).unwrap();
    fs::write(
        package.join("skills").join(directory).join("SKILL.md"),
        format!("---\n{fields}\n---\nbody\n"),
    )
    .unwrap();
}

#[test]
fn managed_python_requires_unique_declared_contained_packages() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let manifest = serde_json::json!({
        "$schema": MANIFEST_SCHEMA, "name": "cad",
        "extensions": {"rustx": {"python": ["geometry", "missing", "../escape", "duplicate", "linked"]}}
    });
    fs::write(path.join("plugin.json"), manifest.to_string()).unwrap();
    fs::write(
        path.join("mcp.json"),
        serde_json::json!({
            "$schema": MCP_SCHEMA,
            "mcpServers": {
                "duplicate": {"type":"stdio", "command":"drawing"},
                "forged": {"type":"managed-python"}
            }
        })
        .to_string(),
    )
    .unwrap();
    for name in ["geometry", "duplicate", "implicit"] {
        let package = path.join("tools").join(name);
        fs::create_dir_all(&package).unwrap();
        fs::write(
            package.join("server.py"),
            "raise Exception('never execute on discovery')",
        )
        .unwrap();
        fs::write(package.join("requirements.txt"), "").unwrap();
    }
    symlink("../..", path.join("tools/linked")).unwrap();
    let loaded = descriptor(path);
    assert_eq!(loaded.servers.len(), 2);
    assert!(matches!(
        loaded.servers[0].transport,
        PluginMcpTransport::Stdio { .. }
    ));
    assert_eq!(loaded.servers[1].raw_server, "geometry");
    assert!(matches!(
        loaded.servers[1].transport,
        PluginMcpTransport::ManagedPython
    ));
    assert_eq!(loaded.diagnostics.len(), 5);
}
