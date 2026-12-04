use super::PluginDescriptor;
use super::diagnostics::{PluginBoundary, PluginDiagnostic, PluginDiagnosticCode};
use super::loader::{io_code, load_descriptor, read_manifest};
use super::manifest::MANIFEST_PATH;
use super::reader::{CollectionAccess, PackageReader, ReadBudget};
use crate::local_runtime::session_runtime_manager::{
    LocalExecutionEndpoint, standing_plugin_authority,
};
use crate::runtime::CancellationSignal;
use rustx_confined_fs::{Expectation, PackageDirectory, WriteTarget};
use rustx_execution_protocol::EntryKind;
use rustx_types::plugins::{
    PluginBindingKey, PluginRef, PluginRelease, PluginSourceId, PluginSourceScope,
};
use serde::{Deserialize, Serialize};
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
const MAX_INSTALLATIONS: usize = 128;
// Fixed-size digest and generation pairs keep the entire state below the source file limit.
const MAX_RELOADED_RELEASES: usize = 64;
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

/// Host-owned refresh metadata. Workspace publication uses the Client's source writer.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginRefreshState {
    #[serde(deserialize_with = "crate::runtime::workflow::deserialize_unique_map")]
    revisions: BTreeMap<PluginBindingKey, PluginRefreshHistory>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct PluginRefreshHistory(Vec<(String, String)>);

impl PluginRefreshHistory {
    pub(crate) fn latest(&self) -> Option<&str> {
        self.0.last().map(|(_, revision)| revision.as_str())
    }

    pub(crate) fn revision(&self, name: &str, release: &PluginRelease) -> Option<&str> {
        let key = release_key(name, release);
        self.0
            .iter()
            .find(|(id, _)| *id == key)
            .map(|(_, revision)| revision.as_str())
    }
}

fn release_key(name: &str, release: &PluginRelease) -> String {
    evidence(b"rustx plugin refresh release v1\0", &(name, release))
}

impl PluginRefreshState {
    /// Read a bounded, closed refresh document.
    /// # Errors
    /// Rejects malformed, oversized or invalid refresh state.
    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        let state: Self = serde_json::from_slice(bytes).map_err(io::Error::other)?;
        if state.revisions.len() > MAX_INSTALLATIONS
            || state.revisions.values().any(|history| {
                history.0.len() > MAX_RELOADED_RELEASES
                    || history.0.iter().any(|(key, revision)| {
                        !rustx_execution_protocol::skills::valid_cache_id(key)
                            || !super::valid_refresh(revision)
                    })
            })
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(state)
    }

    /// Advance a refresh document only if this slot still has the observed generation.
    /// # Errors
    /// Rejects concurrent changes and attempts to exceed the document limit.
    pub(crate) fn advance(
        &mut self,
        reference: &PluginRef,
        expected: Option<&str>,
        collection: &Path,
        endpoint: Option<&LocalExecutionEndpoint>,
    ) -> io::Result<String> {
        let binding = &reference.source.binding;
        if self
            .revisions
            .get(binding)
            .and_then(PluginRefreshHistory::latest)
            != expected
        {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let signal = CancellationSignal::default();
        let access = endpoint.map_or(CollectionAccess::Local, CollectionAccess::Workspace);
        let children = access.children(collection, &ReadBudget::new(&signal))?;
        let live: BTreeSet<_> = children
            .iter()
            .filter(|(_, kind)| *kind == EntryKind::Directory)
            .map(|(name, _)| name.as_str())
            .collect();
        if !live.contains(binding.as_str()) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        self.revisions
            .retain(|slot, _| live.contains(slot.as_str()));
        if self.revisions.len() >= MAX_INSTALLATIONS && !self.revisions.contains_key(binding) {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let release = release_key(&reference.name, &reference.release);
        let revision = uuid::Uuid::new_v4().simple().to_string();
        let history = &mut self.revisions.entry(binding.clone()).or_default().0;
        history.retain(|(key, _)| *key != release);
        if history.len() == MAX_RELOADED_RELEASES {
            history.remove(0);
        }
        history.push((release, revision.clone()));
        Ok(revision)
    }

    pub(crate) fn encode(&self) -> io::Result<Vec<u8>> {
        let limit =
            usize::try_from(rustx_bounded_file::MAX_RESOURCE_BYTES).map_err(io::Error::other)?;
        rustx_bounded_json::encode_capped_bytes(self, limit).map_err(io::Error::other)
    }
}

/// Atomically advance the host-owned refresh revision for a local collection.
/// The source transaction owns the surrounding collection revision check.
/// # Errors
/// Rejects invalid state and concurrent replacement of the refresh document.
pub fn force_local_plugin_refresh(
    agents: &Path,
    reference: &PluginRef,
    expected: Option<&str>,
) -> io::Result<String> {
    use std::io::Write;

    let directory = PackageDirectory::open(agents)?;
    let target = WriteTarget::prepare(
        directory,
        std::ffi::OsStr::new(PLUGIN_REFRESH_STATE),
        Vec::new(),
        Expectation::Current,
    )?;
    let mut state = if target.original().is_some() {
        PluginRefreshState::decode(
            &target.read_original_bounded(rustx_bounded_file::MAX_RESOURCE_BYTES)?,
        )?
    } else {
        PluginRefreshState::default()
    };
    let revision = state.advance(reference, expected, &agents.join(PLUGIN_COLLECTION), None)?;
    let bytes = state.encode()?;
    target
        .stage(|file| file.write_all(&bytes))?
        .publish()?
        .finish()?;
    Ok(revision)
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
        let observed = access
            .children(&collection.path, &budget)
            .and_then(|children| {
                let children: Vec<_> = children
                    .into_iter()
                    .filter(|(_, kind)| matches!(kind, EntryKind::Directory | EntryKind::Symlink))
                    .filter_map(|(name, kind)| {
                        PluginBindingKey::try_from(name)
                            .ok()
                            .map(|binding| (binding, kind))
                    })
                    .collect();
                if children.len() > MAX_INSTALLATIONS {
                    return Err(io::ErrorKind::FileTooLarge.into());
                }
                let state = access
                    .read_host_state(&state_path, &budget, rustx_bounded_file::MAX_RESOURCE_BYTES)?
                    .as_deref()
                    .map(PluginRefreshState::decode)
                    .transpose()?
                    .unwrap_or_default();
                let authority = (!children.is_empty())
                    .then(|| collection.authority(&budget))
                    .transpose()?;
                Ok((children, state, authority))
            });
        match observed {
            Ok((children, state, authority)) => {
                for (binding, kind) in children {
                    let path = collection.path.join(binding.as_str());
                    watch_file(&mut catalog.watch_paths, &path.join(MANIFEST_PATH));
                    let installation = self.observe_package(
                        access,
                        &budget,
                        path,
                        kind,
                        PluginSourceId {
                            scope: collection.scope,
                            authority: authority.clone().unwrap_or_default(),
                            binding: binding.clone(),
                        },
                        state.revisions.get(&binding).cloned().unwrap_or_default(),
                        incarnation.map(|id| (id, load_components)),
                        &mut catalog.watch_paths,
                    );
                    catalog.complete &= installation
                        .diagnostics
                        .iter()
                        .all(|diagnostic| diagnostic.code != PluginDiagnosticCode::Unavailable);
                    catalog.installations.insert(binding, installation);
                }
                let manifest_facts: Vec<_> = catalog
                    .installations
                    .iter()
                    .map(|(binding, installation)| {
                        (
                            binding,
                            &installation.reference,
                            installation
                                .reference
                                .is_none()
                                .then_some(&installation.diagnostics),
                        )
                    })
                    .collect();
                catalog.revision = evidence(
                    b"rustx plugin index v1\0",
                    &(authority, state, manifest_facts),
                );
            }
            Err(error) => {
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
            refresh: refreshes
                .revision(&manifest.name, &release)
                .map(str::to_owned),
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
    let Ok(names) = root.names(MAX_INSTALLATIONS) else {
        return plan;
    };
    for name in names {
        let Some(slot) = name.to_str() else { continue };
        if PluginBindingKey::try_from(slot.to_owned()).is_err() {
            continue;
        }
        let Ok(package) = root.descend(&name) else {
            continue;
        };
        let package_path = collection.join(&name);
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
    }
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

fn evidence(domain: &[u8], facts: &impl Serialize) -> String {
    let mut digest = Sha256::new();
    digest.update(domain);
    digest.update(serde_json::to_vec(facts).expect("serializable plugin evidence"));
    format!("{:x}", digest.finalize())
}
