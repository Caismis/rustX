use super::PluginDescriptor;
use super::diagnostics::{PluginBoundary, PluginDiagnostic, PluginDiagnosticCode};
use super::loader::{io_code, load_descriptor, read_manifest};
use super::manifest::MANIFEST_PATH;
use super::reader::{CollectionAccess, PackageReader, ReadBudget};
use super::refresh::{PluginRefreshHistory, PluginRefreshState};
use crate::local_runtime::session_runtime_manager::{
    LocalExecutionEndpoint, standing_plugin_authority,
};
use crate::runtime::CancellationSignal;
use rustx_confined_fs::PackageDirectory;
use rustx_execution_protocol::EntryKind;
use rustx_types::plugins::{
    PluginBindingKey, PluginRef, PluginRelease, PluginSourceId, PluginSourceScope,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub const PLUGIN_COLLECTION: &str = "plugins";
pub const PLUGIN_REFRESH_STATE: &str = ".rustx-plugin-state.json";
const MAX_CACHE_ENTRIES: usize = 512;
const MAX_CACHE_BYTES: usize = 32 * 1024 * 1024;

pub type PluginWatchPaths = BTreeMap<PathBuf, Option<BTreeSet<OsString>>>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum PluginCacheRelease {
    Declared(String),
    Binding(String),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct PluginCacheKey {
    pub source: PluginSourceId,
    pub name: String,
    pub release: PluginCacheRelease,
    pub refresh: Option<String>,
}

impl PluginCacheKey {
    #[must_use]
    pub fn for_binding(reference: &PluginRef, incarnation: &str) -> Self {
        Self {
            source: reference.source.clone(),
            name: reference.name.clone(),
            release: match &reference.release {
                PluginRelease::Version(version) => PluginCacheRelease::Declared(version.clone()),
                PluginRelease::Unversioned => PluginCacheRelease::Binding(incarnation.to_owned()),
            },
            refresh: reference.refresh.clone(),
        }
    }

    /// Stable Client data directory identity shared by every release of this installation.
    #[must_use]
    pub fn installation_key(&self) -> String {
        evidence(b"rustx plugin installation v1\0", &self.source)
    }

    /// SHA-256 over the typed key, using JSON's unambiguous string framing.
    #[must_use]
    pub fn storage_key(&self) -> String {
        evidence(b"rustx plugin cache v1\0", self)
    }
}

#[derive(Debug, Clone)]
pub struct PluginInstallation {
    pub reference: Option<PluginRef>,
    pub cache_key: Option<PluginCacheKey>,
    pub(crate) refreshes: PluginRefreshHistory,
    pub descriptor: Option<Arc<PluginDescriptor>>,
    pub diagnostics: Vec<PluginDiagnostic>,
}

#[derive(Debug, Clone)]
pub struct PluginCatalog {
    pub collection: PathBuf,
    pub revision: String,
    pub installations: BTreeMap<PluginBindingKey, PluginInstallation>,
    pub watch_paths: PluginWatchPaths,
    pub complete: bool,
    pub diagnostics: Vec<PluginDiagnostic>,
}

pub(crate) struct PluginCollection<'a> {
    pub scope: PluginSourceScope,
    pub path: PathBuf,
    pub host_home: &'a Path,
    pub endpoint: Option<&'a LocalExecutionEndpoint>,
}

impl PluginCollection<'_> {
    fn authority(&self, budget: &ReadBudget<'_>) -> io::Result<String> {
        if let Some(endpoint) = self.endpoint {
            return endpoint.read_workspace_source(&self.path, budget.deadline, |connection, _| {
                budget.check()?;
                connection.plugin_source_authority(budget.deadline)
            });
        }
        let workspace = (self.scope == PluginSourceScope::Workspace).then(|| {
            self.path
                .parent()
                .and_then(Path::parent)
                .unwrap_or(&self.path)
        });
        let physical = workspace.unwrap_or(&self.path);
        let identity = PackageDirectory::open(physical)?
            .entry_metadata(Path::new(""))?
            .identity;
        let mut digest = Sha256::new();
        digest.update(if workspace.is_some() {
            b"rustx workspace plugin authority v1\0".as_slice()
        } else {
            b"rustx user plugin authority v1\0".as_slice()
        });
        digest.update(standing_plugin_authority(self.host_home)?);
        digest.update((physical.as_os_str().len() as u64).to_be_bytes());
        digest.update(physical.as_os_str().as_encoded_bytes());
        digest.update(identity);
        Ok(format!("{:x}", digest.finalize()))
    }
}

#[derive(Debug, Default)]
pub struct PluginIndex {
    descriptors: Mutex<VecDeque<CachedDescriptor>>,
}

#[derive(Debug)]
struct CachedDescriptor {
    key: PluginCacheKey,
    descriptor: Arc<PluginDescriptor>,
    weight: usize,
}

impl PluginIndex {
    pub(crate) fn observe(
        &self,
        collection: &PluginCollection<'_>,
        incarnation: Option<&str>,
        signal: &CancellationSignal,
    ) -> PluginCatalog {
        self.observe_inner(collection, incarnation, signal, true)
    }

    pub(crate) fn observe_binding(
        &self,
        collection: &PluginCollection<'_>,
        incarnation: Option<&str>,
        signal: &CancellationSignal,
    ) -> PluginCatalog {
        self.observe_inner(collection, incarnation, signal, false)
    }

    fn observe_inner(
        &self,
        collection: &PluginCollection<'_>,
        incarnation: Option<&str>,
        signal: &CancellationSignal,
        load_components: bool,
    ) -> PluginCatalog {
        let mut catalog = PluginCatalog {
            collection: collection.path.clone(),
            revision: String::new(),
            installations: BTreeMap::new(),
            watch_paths: PluginWatchPaths::new(),
            complete: true,
            diagnostics: Vec::new(),
        };
        let budget = ReadBudget::new(signal);
        let access = collection
            .endpoint
            .map_or(CollectionAccess::Local, CollectionAccess::Workspace);
        let parent = collection.path.parent().expect("plugin collection parent");
        let state_path = parent.join(PLUGIN_REFRESH_STATE);
        watch_file(&mut catalog.watch_paths, &collection.path);
        catalog.watch_paths.insert(collection.path.clone(), None);
        watch_file(&mut catalog.watch_paths, &state_path);
        let observed = (|| -> io::Result<String> {
            let head = access.read_host_state(
                &state_path,
                &budget,
                rustx_bounded_file::MAX_RESOURCE_BYTES,
            )?;
            let state = PluginRefreshState::load(head.as_deref(), parent, access, &budget)?;
            let mut authority = None;
            access.visit_installations(&collection.path, &budget, |binding, kind| {
                if authority.is_none() {
                    authority = Some(collection.authority(&budget)?);
                }
                let path = collection.path.join(binding.as_str());
                watch_file(&mut catalog.watch_paths, &path.join(MANIFEST_PATH));
                let installation = self.observe_package(
                    access,
                    &budget.for_package(),
                    path,
                    kind,
                    PluginSourceId {
                        scope: collection.scope,
                        authority: authority.clone().expect("observed authority"),
                        binding: binding.clone(),
                    },
                    state.history(&binding)?,
                    incarnation.map(|id| (id, load_components)),
                    &mut catalog.watch_paths,
                );
                catalog.complete &= installation
                    .diagnostics
                    .iter()
                    .all(|diagnostic| diagnostic.code != PluginDiagnosticCode::Unavailable);
                catalog.installations.insert(binding, installation);
                Ok(())
            })?;
            // Hash the sorted generation, independent of native enumeration
            // order. The head transitively commits to all refresh pages.
            let mut digest = Sha256::new();
            digest.update(b"rustx plugin index v2\0");
            serde_json::to_writer(&mut digest, &authority).map_err(io::Error::other)?;
            digest.update(Sha256::digest(head.as_deref().unwrap_or_default()));
            for (binding, installation) in &catalog.installations {
                budget.check()?;
                serde_json::to_writer(
                    &mut digest,
                    &(
                        binding,
                        &installation.reference,
                        installation
                            .reference
                            .is_none()
                            .then_some(&installation.diagnostics),
                    ),
                )
                .map_err(io::Error::other)?;
            }
            Ok(format!("{:x}", digest.finalize()))
        })();
        match observed {
            Ok(revision) => catalog.revision = revision,
            Err(error) => {
                catalog.installations.clear();
                catalog.complete = false;
                catalog.diagnostics.push(PluginDiagnostic::new(
                    PluginBoundary::PackagePath,
                    io_code(&error),
                    "",
                    "Cannot observe the plugin collection or its host refresh state",
                ));
                catalog.revision =
                    evidence(b"rustx unavailable plugin index v1\0", &catalog.diagnostics);
            }
        }
        catalog
    }

    #[allow(clippy::too_many_arguments)]
    fn observe_package(
        &self,
        access: CollectionAccess<'_>,
        budget: &ReadBudget<'_>,
        path: PathBuf,
        kind: EntryKind,
        source: PluginSourceId,
        refreshes: PluginRefreshHistory,
        incarnation: Option<(&str, bool)>,
        watch_paths: &mut PluginWatchPaths,
    ) -> PluginInstallation {
        let unavailable = |diagnostic| PluginInstallation {
            reference: None,
            cache_key: None,
            refreshes: PluginRefreshHistory::default(),
            descriptor: None,
            diagnostics: vec![diagnostic],
        };
        if kind != EntryKind::Directory {
            return unavailable(PluginDiagnostic::new(
                PluginBoundary::PackagePath,
                PluginDiagnosticCode::Invalid,
                "",
                "Installation must be a real directory under the plugin collection. Symlinked installation directories are unsupported.",
            ));
        }
        let report = path.join(rustx_execution_protocol::skills::PLUGIN_IMPORT_DENIALS);
        let reader = match PackageReader::open(access, path, budget) {
            Ok(reader) => reader,
            Err(error) => {
                return unavailable(PluginDiagnostic::new(
                    PluginBoundary::PackagePath,
                    io_code(&error),
                    "",
                    "Cannot open the plugin directory",
                ));
            }
        };
        let (manifest, mut diagnostics) = read_manifest(&reader);
        for path in &*reader.manifest_paths.borrow() {
            watch_file(watch_paths, path);
        }
        diagnostics.extend(import_diagnostics(access, budget, &report));
        let Some(manifest) = manifest else {
            return PluginInstallation {
                reference: None,
                cache_key: None,
                refreshes,
                descriptor: None,
                diagnostics,
            };
        };
        let release = manifest.version.clone().into();
        let reference = PluginRef {
            source,
            name: manifest.name.clone(),
            refresh: match refreshes.lookup(&manifest.name, &release) {
                Ok(value) => value,
                Err(error) => {
                    return unavailable(refresh_error(&error));
                }
            },
            release,
        };
        let Some((incarnation, load_components)) = incarnation else {
            return PluginInstallation {
                reference: Some(reference),
                cache_key: None,
                refreshes,
                descriptor: None,
                diagnostics,
            };
        };
        let key = PluginCacheKey::for_binding(&reference, incarnation);
        if !load_components {
            return PluginInstallation {
                reference: Some(reference),
                cache_key: Some(key),
                refreshes,
                descriptor: Some(Arc::new(PluginDescriptor {
                    manifest,
                    skills: Vec::new(),
                    servers: Vec::new(),
                    diagnostics: diagnostics.clone(),
                })),
                diagnostics,
            };
        }
        let descriptor = self.cached(&key).unwrap_or_else(|| {
            let descriptor = Arc::new(load_descriptor(&reader, manifest, diagnostics));
            if budget.check().is_ok()
                && descriptor
                    .diagnostics
                    .iter()
                    .all(|diagnostic| diagnostic.code != PluginDiagnosticCode::Unavailable)
            {
                self.retain(&key, descriptor)
            } else {
                descriptor
            }
        });
        PluginInstallation {
            reference: Some(reference),
            cache_key: Some(key),
            refreshes,
            diagnostics: descriptor.diagnostics.clone(),
            descriptor: Some(descriptor),
        }
    }

    fn cached(&self, key: &PluginCacheKey) -> Option<Arc<PluginDescriptor>> {
        let mut cache = self.descriptors.lock().expect("plugin descriptor cache");
        let index = cache.iter().position(|entry| &entry.key == key)?;
        let entry = cache.remove(index)?;
        let descriptor = Arc::clone(&entry.descriptor);
        cache.push_back(entry);
        Some(descriptor)
    }

    fn retain(
        &self,
        key: &PluginCacheKey,
        descriptor: Arc<PluginDescriptor>,
    ) -> Arc<PluginDescriptor> {
        let Ok(encoded) = rustx_bounded_json::encode_capped_bytes(&descriptor, MAX_CACHE_BYTES)
        else {
            return descriptor;
        };
        let weight = encoded.len();
        let mut cache = self.descriptors.lock().expect("plugin descriptor cache");
        if let Some(entry) = cache.iter().find(|entry| entry.key == *key) {
            return Arc::clone(&entry.descriptor);
        }
        let mut total = cache.iter().map(|entry| entry.weight).sum::<usize>() + weight;
        while cache.len() >= MAX_CACHE_ENTRIES || total > MAX_CACHE_BYTES {
            let Some(removed) = cache.pop_front() else {
                break;
            };
            total -= removed.weight;
        }
        cache.push_back(CachedDescriptor {
            key: key.clone(),
            descriptor: Arc::clone(&descriptor),
            weight,
        });
        descriptor
    }
}

fn refresh_error(error: &io::Error) -> PluginDiagnostic {
    PluginDiagnostic::new(
        PluginBoundary::PackagePath,
        io_code(error),
        "",
        "Cannot read plugin refresh history",
    )
}

fn import_diagnostics(
    access: CollectionAccess<'_>,
    budget: &ReadBudget<'_>,
    report: &Path,
) -> Vec<PluginDiagnostic> {
    use rustx_execution_protocol::skills::{MAX_PLUGIN_DENIAL_BYTES, valid_plugin_denials};

    access
        .read_host_state(report, budget, MAX_PLUGIN_DENIAL_BYTES)
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<Vec<PathBuf>>(&bytes).ok())
        .filter(|paths| valid_plugin_denials(paths))
        .unwrap_or_default()
        .iter()
        .map(|path| PluginDiagnostic::skipped_link(path))
        .collect()
}

pub(crate) fn local_manifest_watch_paths(collection: &Path) -> PluginWatchPaths {
    let mut plan = PluginWatchPaths::new();
    watch_file(&mut plan, collection);
    plan.insert(collection.to_path_buf(), None);
    let Ok(root) = PackageDirectory::open(collection) else {
        return plan;
    };
    let _ = root.visit_names(|name| {
        let Some(slot) = name.to_str() else {
            return Ok(());
        };
        if PluginBindingKey::try_from(slot.to_owned()).is_err() {
            return Ok(());
        }
        let Ok(package) = root.child(name) else {
            return Ok(());
        };
        let package_path = collection.join(name);
        let marker = Path::new(MANIFEST_PATH);
        watch_file(&mut plan, &package_path.join(marker));
        if let Ok(resolved) = package.resolve_resource(&package_path, marker) {
            for relative in resolved
                .link_paths
                .into_iter()
                .chain(resolved.unresolved_path)
                .chain(resolved.entry.map(|entry| entry.relative_path))
            {
                watch_file(&mut plan, &package_path.join(relative));
            }
        }
        Ok(())
    });
    plan
}

fn watch_file(paths: &mut PluginWatchPaths, path: &Path) {
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Some(names) = paths
            .entry(parent.to_path_buf())
            .or_insert_with(|| Some(BTreeSet::new()))
    {
        names.insert(name.to_os_string());
    }
}

pub(super) fn evidence(domain: &[u8], facts: &impl Serialize) -> String {
    let mut digest = Sha256::new();
    digest.update(domain);
    serde_json::to_writer(&mut digest, facts).expect("serializable plugin evidence");
    format!("{:x}", digest.finalize())
}
