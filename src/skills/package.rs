//! Skill package discovery, parsing, and validation (M6, Issue #280).
//!
//! # Ownership
//!
//! This module owns exactly one question per candidate: **is this directory
//! a valid Agent Skills package?** It does not decide which Agent may see a
//! Skill, and it does not decide where sources live — [`rustx_packages::skills::source`] owns
//! source identity and root resolution, and
//! [`crate::runtime::agent_profile`] owns capability selection.
//!
//! Discovery follows ordered User and Workspace collections, stopping
//! recursion at the first SKILL.md in a directory. A standalone Markdown
//! instruction file directly in a collection root can also define a Skill.
//!
//! # Resource boundary
//!
//! Skill packages remain current filesystem resources. Discovery freezes
//! identities, versions, and catalog metadata at
//! candidate-generation time. Package *bodies* are read at use time through
//! ordinary tool semantics — discovery never loads a `SKILL.md` body into
//! model context. Only definition edits publish a later generation at the
//! existing safe boundary. Bodies and assets remain live Tool inputs.

mod locations;

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

use rustx_confined_fs::{FileMetadata, PackageDirectory};
use rustx_execution_protocol::EntryKind;

use super::workspace::Marker;
use std::path::{Path, PathBuf};
use {
    super::tree::{Client, SkillWatchObservation},
    rustx_packages::skills::tree::{Native, SkillTree},
};

use crate::local_runtime::session_runtime_manager::{LocalExecutionEndpoint, UserSkillLease};
use crate::runtime::identity::{SkillId, SkillVersionId};
use crate::skills::diagnostics::{ShadowedSkill, SkillDiagnostic, SkillProvenance};
use rustx_declarations::plugins::PluginProvenance;
use rustx_packages::skills::identity::definition_version_id;
use rustx_packages::skills::source::{AutomaticSkillRoot, SkillSource};

use rustx_packages::skills::package::SKILL_MARKDOWN_FILE;

/// The recommended maximum length of a standard Skill name.
pub const MAX_SKILL_NAME_CHARS: usize = 64;
/// The recommended maximum length of a standard Skill description.
pub const MAX_SKILL_DESCRIPTION_CHARS: usize = 1024;

/// A parsing/validation failure of **one** Skill package.
///
/// Every variant identifies the responsible candidate. A failure here
/// excludes exactly that candidate and is preserved verbatim inside
/// [`SkillDiagnostic::PackageInvalid`]; it never fails discovery, and it
/// never suppresses an unrelated valid package.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(tag = "cause", rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum SkillPackageError {
    /// The `SKILL.md` frontmatter is malformed YAML or violates the
    /// standard shape.
    MalformedFrontmatter {
        directory: String,
        #[serde(skip)]
        detail: String,
    },
    /// The description is missing, empty, or not a string.
    InvalidDescription {
        directory: String,
        #[serde(skip)]
        detail: String,
    },
    /// The canonical package root is not losslessly representable as UTF-8,
    /// so it cannot be published as a model-visible location.
    UnrepresentableRoot { path: String },
}

impl SkillPackageError {
    pub(crate) fn redacted(&self) -> Self {
        let mut error = self.clone();
        match &mut error {
            Self::MalformedFrontmatter { detail, .. } | Self::InvalidDescription { detail, .. } => {
                detail.clear();
            }
            Self::UnrepresentableRoot { .. } => {}
        }
        error
    }
}

impl core::fmt::Display for SkillPackageError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::MalformedFrontmatter { directory, detail } => {
                write!(f, "skill {directory:?}: malformed frontmatter: {detail}")
            }
            Self::InvalidDescription { directory, detail } => {
                write!(f, "skill {directory:?}: invalid description: {detail}")
            }
            Self::UnrepresentableRoot { path } => write!(
                f,
                "the skill package root {path} is not valid UTF-8 and cannot be published as a \
                 model-visible location"
            ),
        }
    }
}

impl std::error::Error for SkillPackageError {}

/// One discovered and validated Skill package.
///
/// The package is immutable after discovery: its `SkillVersionId` is
/// derived only from its normalized frontmatter definition. Generic metadata
/// is preserved verbatim and never interpreted as an executable dependency.
/// The advertised location is
/// the absolute path under its collection, retaining links within the collection
/// so the model finds resources beside the offered instruction file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillPackage {
    id: SkillId,
    version_id: SkillVersionId,
    definition: Arc<Frontmatter>,
    plugin: Option<PluginProvenance>,
    location: String,
    offered_source: PathBuf,
    instruction_source: PathBuf,
    source: SkillSource,
    marker_revision: Option<FileMetadata>,
    pub(crate) client_revision: Option<rustx_execution_protocol::ResourceRevision>,
    enabled_by_host: bool,
    client_lease: Option<Arc<UserSkillLease>>,
}

impl SkillPackage {
    /// The Agent Plugins package that owns this definition, when one does.
    ///
    /// Provenance, never identity: a plugin Skill keeps its original
    /// frontmatter definition and marker bytes, and only its **runtime**
    /// identity is plugin-qualified.
    #[must_use]
    pub fn plugin(&self) -> Option<&PluginProvenance> {
        self.plugin.as_ref()
    }

    /// The original, unqualified Skill name declared by the package's
    /// frontmatter. Native packages have no separate runtime name.
    #[must_use]
    pub fn declared_name(&self) -> &str {
        &self.definition.name
    }

    pub(crate) fn from_plugin(
        provenance: &PluginProvenance,
        root: &Path,
        skill: &crate::plugins::PluginSkill,
        source: SkillSource,
        client_lease: Option<Arc<UserSkillLease>>,
    ) -> Option<Self> {
        let marker = root.join(&skill.marker_relative);
        let location = marker.to_str()?.to_owned();
        let frontmatter = Frontmatter {
            name: skill.frontmatter.name.clone(),
            description: skill.frontmatter.description.clone(),
            metadata: skill
                .frontmatter
                .metadata
                .clone()
                .unwrap_or_default()
                .into_iter()
                .map(|(key, value)| (key, serde_json::Value::String(value)))
                .collect(),
            license: skill.frontmatter.license.clone(),
            compatibility: skill.frontmatter.compatibility.clone(),
            allowed_tools: skill.frontmatter.allowed_tools.clone(),
            disable_model_invocation: false,
        };
        let runtime_name = format!("{}:{}", provenance.reference.name, frontmatter.name);
        let version_id = definition_version_id(&frontmatter);
        Some(Self {
            id: SkillId::new(runtime_name),
            version_id,
            definition: frontmatter.into(),
            plugin: Some(provenance.clone()),
            location,
            offered_source: marker.clone(),
            instruction_source: marker,
            source,
            marker_revision: None,
            client_revision: None,
            enabled_by_host: false,
            client_lease,
        })
    }

    pub(crate) fn enable_for_snapshot(&mut self) {
        self.enabled_by_host = true;
    }

    pub(crate) fn enabled_by_default(&self) -> bool {
        self.enabled_by_host
            || self
                .metadata()
                .get(rustx_packages::skills::frontmatter::DEFAULT_DISABLED_KEY)
                .and_then(serde_json::Value::as_bool)
                != Some(true)
    }

    /// The source authority that published this package.
    ///
    /// Provenance, never identity: the content-derived `SkillVersionId` is
    /// deliberately independent of it, so the *same* package moved between
    /// the global and workspace roots stays the same package.
    #[must_use]
    pub const fn source(&self) -> SkillSource {
        self.source
    }

    /// The discovered Skill name, used as the logical `SkillId`.
    #[must_use]
    pub fn id(&self) -> &SkillId {
        &self.id
    }

    /// The normalized frontmatter definition version, independent of body/assets.
    #[must_use]
    pub fn version_id(&self) -> &SkillVersionId {
        &self.version_id
    }

    /// The canonical runtime Skill name.
    ///
    /// Native packages use their validated frontmatter name. A plugin package
    /// uses its plugin-qualified runtime identity, which is also its `SkillId`,
    /// catalog entry name and provenance name.
    #[must_use]
    pub fn name(&self) -> &str {
        self.id.as_str()
    }

    /// The standard validated Skill description.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.definition.description
    }

    /// The preserved standard `metadata` map.
    ///
    /// Values such as `rustx.python-dependencies` and
    /// `rustx.node-dependencies` stay uninterpreted metadata. They do not
    /// select packages, grant permissions, or change the tool environment.
    #[must_use]
    pub fn metadata(&self) -> &BTreeMap<String, serde_json::Value> {
        &self.definition.metadata
    }

    /// The preserved standard optional `license` field.
    #[must_use]
    pub fn license(&self) -> Option<&str> {
        self.definition.license.as_deref()
    }

    /// The preserved standard optional `compatibility` field.
    #[must_use]
    pub fn compatibility(&self) -> Option<&str> {
        self.definition.compatibility.as_deref()
    }

    /// The preserved standard optional `allowed-tools` field. M6 parses and
    /// preserves it but invents no runtime policy for it.
    #[must_use]
    pub fn allowed_tools(&self) -> Option<&str> {
        self.definition.allowed_tools.as_deref()
    }

    /// The model-visible path of this package's `SKILL.md`.
    ///
    /// This is the one published address: the catalog projects it verbatim,
    /// and the model hands it straight back to Read and Bash.
    #[must_use]
    pub fn location(&self) -> &str {
        &self.location
    }

    pub(crate) fn offered_source(&self) -> &Path {
        &self.offered_source
    }

    pub(crate) fn instruction_source(&self) -> &Path {
        &self.instruction_source
    }

    /// Whether this validated Skill is omitted from the model catalog.
    #[must_use]
    pub fn disable_model_invocation(&self) -> bool {
        self.definition.disable_model_invocation
    }
    pub(crate) fn definition(&self) -> serde_json::Value {
        serde_json::to_value(&self.definition).expect("validated Skill definition serializes")
    }
}

/// The configured Skill discovery authorities of one candidate generation.
///
/// This is *where packages may be found*, never *which Skills an Agent may
/// see*. The two roots come from the process-bound User home and the Workspace.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SkillDiscoveryConfig {
    /// Resolved automatic source roots. A missing root is an empty set.
    pub automatic: Vec<AutomaticSkillRoot>,
}

impl SkillDiscoveryConfig {
    /// A configuration scanning exactly one workspace collection root.
    #[must_use]
    pub fn workspace_root(root: impl Into<PathBuf>) -> Self {
        Self {
            automatic: vec![AutomaticSkillRoot {
                source: SkillSource::Workspace,
                root: root.into(),
            }],
        }
    }
}

/// The deterministic outcome of one discovery pass.
///
/// The three parts are computed together and frozen together: the effective
/// packages, their provenance, and every typed fact about what was excluded
/// or shadowed on the way there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillDiscoveryOutcome {
    pub(crate) observed_workspace: Arc<super::tree::ObservedSkillDirectories>,
    /// Winning malformed identities, retained for source inventory and shadowing.
    pub invalid: Vec<SkillProvenance>,
    /// Resolved collection roots, including roots with no packages.
    pub roots: Vec<AutomaticSkillRoot>,
    /// The effective packages, ordered by validated Skill name.
    pub packages: Vec<SkillPackage>,
    /// The provenance of every effective identity, ordered by name.
    pub provenance: Vec<SkillProvenance>,
    /// Canonically ordered generation-scoped diagnostics.
    pub diagnostics: Vec<SkillDiagnostic>,
}

impl SkillDiscoveryOutcome {
    pub(crate) fn revision(&self) -> String {
        use sha2::{Digest, Sha256};
        let facts = serde_json::to_vec(&(
            &self.roots,
            &self.provenance,
            &self.invalid,
            self.diagnostics
                .iter()
                .map(|fact| (fact, fact.to_string()))
                .collect::<Vec<_>>(),
            self.packages
                .iter()
                .map(|package| (package.id(), package.version_id()))
                .collect::<Vec<_>>(),
        ))
        .expect("Skill discovery facts serialize");
        format!("sha256:{:x}", Sha256::digest(facts))
    }
}

/// Discovers Skill packages across the configured collections.
#[derive(Debug, Clone)]
pub struct SkillDiscovery {
    config: SkillDiscoveryConfig,
    cancellation: rustx_transcript::runtime::cancellation::CancellationSignal,
}

#[derive(Debug, Clone)]
struct Candidate {
    source: SkillSource,
    name: String,
    location: String,
    offered: PathBuf,
    identity: PathBuf,
    package: Option<SkillPackage>,
    bound: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct UserSkillCapture {
    root: AutomaticSkillRoot,
    candidates: Vec<Candidate>,
    diagnostics: Vec<SkillDiagnostic>,
}

impl UserSkillCapture {
    pub(crate) fn candidates(&self) -> impl Iterator<Item = (&Path, Option<&FileMetadata>)> + '_ {
        self.candidates.iter().map(|candidate| {
            (
                candidate.offered.as_path(),
                candidate
                    .package
                    .as_ref()
                    .and_then(|package| package.marker_revision.as_ref()),
            )
        })
    }
}

#[derive(Debug, thiserror::Error)]
#[error("User Skill marker changed during capture")]
pub(crate) struct SkillMarkerChanged;

impl SkillMarkerChanged {
    pub(crate) fn io_error() -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, Self)
    }

    pub(crate) fn matches(error: &io::Error) -> bool {
        error
            .get_ref()
            .is_some_and(<dyn std::error::Error + Send + Sync>::is::<Self>)
    }

    pub(crate) fn if_missing(error: io::Error) -> io::Error {
        if error.kind() == io::ErrorKind::NotFound {
            Self::io_error()
        } else {
            error
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("User Skill marker must be a regular file")]
struct SkillMarkerNotRegular;

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub(crate) struct SkillColdCopyLimit {
    marker: PathBuf,
    message: String,
    correction: String,
}

impl SkillColdCopyLimit {
    pub(crate) fn io_error(
        kind: io::ErrorKind,
        marker: PathBuf,
        collection: &Path,
        detail: impl std::fmt::Display,
    ) -> io::Error {
        let ignore = collection.join(".ignore");
        let (remedy, correction) = if marker == collection.join("SKILL.md") {
            let remedy = format!(
                "Move SKILL.md and its attachments into a named package directory, then exclude that directory in the Host User Skills collection .ignore file {}, or remove the oversized package from the collection",
                ignore.display()
            );
            (remedy.clone(), remedy)
        } else {
            (
                format!(
                    "Exclude this package in the Host User Skills collection .ignore file {}",
                    ignore.display()
                ),
                "exclude the package in the Host User Skills collection .ignore".to_owned(),
            )
        };
        let message = format!("User Skill package {} {detail}. {remedy}", marker.display());
        io::Error::new(
            kind,
            Self {
                marker,
                message,
                correction,
            },
        )
    }

    pub(crate) fn correction(&self) -> &str {
        &self.correction
    }

    pub(crate) fn marker(&self) -> &Path {
        &self.marker
    }

    pub(crate) fn in_error(error: &io::Error) -> Option<&Self> {
        error.get_ref()?.downcast_ref::<Self>()
    }
}

fn bound_user_frontmatter(
    offered: &Path,
    signal: &rustx_transcript::runtime::cancellation::CancellationSignal,
) -> io::Result<(Vec<u8>, Option<FileMetadata>)> {
    use rustx_packages::skills::frontmatter::{BUFFER_BYTES, prefix};
    let package = offered.file_name().is_some_and(|name| name == "SKILL.md");
    let source = if package {
        offered.to_owned()
    } else {
        offered
            .canonicalize()
            .map_err(SkillMarkerChanged::if_missing)?
    };
    let parent = source.parent().ok_or(io::ErrorKind::InvalidData)?;
    let parent = parent
        .canonicalize()
        .map_err(SkillMarkerChanged::if_missing)?;
    let name = Path::new(source.file_name().ok_or(io::ErrorKind::InvalidData)?);
    let directory = PackageDirectory::open(&parent).map_err(SkillMarkerChanged::if_missing)?;
    if !directory
        .entry_metadata(name)
        .map_err(SkillMarkerChanged::if_missing)?
        .is_file
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            SkillMarkerNotRegular,
        ));
    }
    let file = directory
        .file(name)
        .map_err(SkillMarkerChanged::if_missing)?;
    let opened = FileMetadata::of(&file)?;
    let header = prefix(
        &mut io::BufReader::with_capacity(BUFFER_BYTES, &file),
        signal,
    );
    if FileMetadata::of(&file)? != opened
        || directory
            .entry_metadata(name)
            .map_err(SkillMarkerChanged::if_missing)?
            != opened
    {
        return Err(SkillMarkerChanged::io_error());
    }
    Ok((header?.0, Some(opened)))
}

impl SkillDiscovery {
    /// Discover only the process-bound User collections.
    #[must_use]
    pub fn user(home: &Path) -> Self {
        Self::user_root(AutomaticSkillRoot::user(home).root)
    }

    /// Discover one explicitly bound user collection.
    #[must_use]
    pub fn user_root(root: PathBuf) -> Self {
        Self {
            config: SkillDiscoveryConfig {
                automatic: vec![AutomaticSkillRoot {
                    source: SkillSource::User,
                    root,
                }],
            },
            cancellation: rustx_transcript::runtime::cancellation::CancellationSignal::new(),
        }
    }

    /// Creates discovery with explicit current runtime authorities.
    ///
    /// There is deliberately no process-environment constructor: the
    /// launch/environment owner resolves the automatic roots (including the
    /// global root, from its captured home directory) and hands them here, so
    /// a test injects an isolated HOME without touching process-global state.
    #[must_use]
    pub fn with_config(config: SkillDiscoveryConfig) -> Self {
        Self {
            config,
            cancellation: rustx_transcript::runtime::cancellation::CancellationSignal::new(),
        }
    }

    /// Attach the native capture owner's cancellation authority to chunked I/O.
    #[must_use]
    pub fn with_cancellation(
        mut self,
        cancellation: rustx_transcript::runtime::cancellation::CancellationSignal,
    ) -> Self {
        self.cancellation = cancellation;
        self
    }

    /// Discovers the effective Skill set in source and collection precedence.
    ///
    /// # Panics
    /// Panics if the internal native reader returns an uncaught collection error.
    #[must_use]
    pub fn discover(&self) -> SkillDiscoveryOutcome {
        self.discover_with(None, None)
            .expect("native Skill observation reports collection errors as diagnostics")
    }

    pub(crate) fn discover_bound(
        &self,
        endpoint: &Arc<LocalExecutionEndpoint>,
    ) -> io::Result<SkillDiscoveryOutcome> {
        self.discover_bound_observed(endpoint, &mut None, |_| ())
            .map(|(outcome, ())| outcome)
    }

    pub(crate) fn discover_bound_observed<T>(
        &self,
        endpoint: &Arc<LocalExecutionEndpoint>,
        observed: &mut Option<SkillWatchObservation>,
        before_projection: impl FnOnce(&SkillDiscoveryOutcome) -> T,
    ) -> io::Result<(SkillDiscoveryOutcome, T)> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        let mut user_sync = None;
        for root in self
            .config
            .automatic
            .iter()
            .filter(|root| root.source == SkillSource::User)
        {
            let home = user_home_from_collection(&root.root)?;
            if user_sync.is_some() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            user_sync = Some(endpoint.sync_user_skills(home, &self.cancellation, deadline)?);
        }
        let client = Client::new(endpoint, &self.config, &self.cancellation, deadline)?;
        let outcome =
            self.discover_with(Some(&client), user_sync.as_ref().map(|sync| &sync.capture));
        let paths = client.finish(outcome.is_ok())?;
        *observed = Some(SkillWatchObservation {
            paths: paths.clone(),
            complete: outcome.is_ok(),
        });
        outcome.and_then(|mut outcome| {
            outcome.observed_workspace = paths;
            let captured = before_projection(&outcome);
            if let Some(sync) = user_sync {
                outcome.project_user_locations(&sync.collection, &sync.paths)?;
                let cache = sync
                    .collection
                    .join(rustx_execution_protocol::skills::CACHE_DIRECTORY);
                for package in &mut outcome.packages {
                    if package.source == SkillSource::User
                        && Path::new(&package.location).starts_with(&cache)
                    {
                        package.client_lease.clone_from(&sync.lease);
                    }
                }
            }
            if std::time::Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "User Skill catalog readiness exceeded its absolute bind deadline",
                ));
            }
            Ok((outcome, captured))
        })
    }

    pub(crate) fn verify_bound(
        &self,
        endpoint: &LocalExecutionEndpoint,
    ) -> io::Result<SkillDiscoveryOutcome> {
        let mut user_capture = None;
        for root in self
            .config
            .automatic
            .iter()
            .filter(|root| root.source == SkillSource::User)
        {
            let home = user_home_from_collection(&root.root)?;
            if user_capture.is_some() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            user_capture = Some(capture_user_skills(
                &home.join("rustx/.agents/skills"),
                &self.cancellation,
            )?);
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        let client = Client::new(endpoint, &self.config, &self.cancellation, deadline)?;
        let mut outcome = self.discover_with(Some(&client), user_capture.as_ref())?;
        outcome.observed_workspace = client.finish(true)?;
        Ok(outcome)
    }

    fn discover_with(
        &self,
        client: Option<&Client<'_>>,
        user_capture: Option<&UserSkillCapture>,
    ) -> io::Result<SkillDiscoveryOutcome> {
        let mut diagnostics = Vec::new();
        let mut candidates = Vec::new();
        let mut roots = Vec::new();
        for source in [SkillSource::Workspace, SkillSource::User] {
            if source == SkillSource::User
                && let Some(capture) = user_capture
            {
                roots.push(capture.root.clone());
                candidates.extend(capture.candidates.clone());
                diagnostics.extend(capture.diagnostics.clone());
                continue;
            }
            let workspace_client = client.filter(|_| source == SkillSource::Workspace);
            let tree: &dyn SkillTree = workspace_client.map_or(&Native, |tree| tree);
            for root in self
                .config
                .automatic
                .iter()
                .filter(|root| root.source == source)
            {
                let canonical = tree
                    .canonical(&root.root)
                    .unwrap_or_else(|_| root.root.clone());
                roots.push(AutomaticSkillRoot {
                    source,
                    root: canonical,
                });
                candidates.extend(collect_automatic_source(
                    root,
                    &mut diagnostics,
                    &self.cancellation,
                    match (client, source) {
                        (None, _) => CollectionView::Native,
                        (Some(client), SkillSource::Workspace) => {
                            CollectionView::BoundWorkspace(client)
                        }
                        (Some(_), SkillSource::User) => CollectionView::BoundUser,
                    },
                )?);
            }
        }
        let mut outcome = resolve_first_candidate_per_name(candidates, diagnostics)?;
        roots.sort();
        roots.dedup();
        outcome.roots = roots;
        if let Some(client) = client {
            let visible = client.user_skill_collection()?;
            outcome.publish_user_paths(&visible, |relative| Ok(visible.join(relative)))?;
        }
        Ok(outcome)
    }
}

fn user_home_from_collection(root: &Path) -> io::Result<&Path> {
    let agents = root
        .parent()
        .filter(|_| root.file_name().is_some_and(|name| name == "skills"))
        .ok_or(io::ErrorKind::InvalidInput)?;
    let product = agents
        .parent()
        .filter(|_| agents.file_name().is_some_and(|name| name == ".agents"))
        .ok_or(io::ErrorKind::InvalidInput)?;
    product
        .parent()
        .filter(|_| product.file_name().is_some_and(|name| name == "rustx"))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "bound User Skills require the official User root",
            )
        })
}

pub(crate) fn capture_user_skills(
    root: &Path,
    cancellation: &rustx_transcript::runtime::cancellation::CancellationSignal,
) -> io::Result<UserSkillCapture> {
    let source = AutomaticSkillRoot {
        source: SkillSource::User,
        root: Native.canonical(root).unwrap_or_else(|_| root.to_owned()),
    };
    let mut diagnostics = Vec::new();
    let candidates = collect_automatic_source(
        &source,
        &mut diagnostics,
        cancellation,
        CollectionView::BoundUser,
    )?;
    Ok(UserSkillCapture {
        root: source,
        candidates,
        diagnostics,
    })
}

impl SkillDiscoveryOutcome {
    pub(crate) fn admit_plugin_packages(&mut self, packages: Vec<SkillPackage>) {
        if packages.is_empty() {
            return;
        }
        for package in packages {
            if self
                .packages
                .iter()
                .any(|existing| existing.id() == package.id())
                || self
                    .provenance
                    .iter()
                    .any(|entry| entry.name == package.name())
            {
                continue;
            }
            self.provenance.push(SkillProvenance {
                name: package.name().to_owned(),
                source: package.source(),
                location: package.location().to_owned(),
                shadowed: Vec::new(),
                plugin: package.plugin().cloned(),
            });
            self.packages.push(package);
        }
        self.packages
            .sort_by(|left, right| left.name().cmp(right.name()));
        self.provenance
            .sort_by(|left, right| left.name.cmp(&right.name));
    }

    fn project_user_locations(
        &mut self,
        client_root: &Path,
        paths: &BTreeMap<PathBuf, PathBuf>,
    ) -> io::Result<()> {
        self.publish_user_paths(client_root, |relative| {
            paths.get(relative).cloned().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "a discovered User Skill was not synchronized",
                )
            })
        })
    }
}

fn resolve_first_candidate_per_name(
    candidates: Vec<Candidate>,
    mut diagnostics: Vec<SkillDiagnostic>,
) -> io::Result<SkillDiscoveryOutcome> {
    let mut identities: BTreeMap<String, Vec<Candidate>> = BTreeMap::new();
    let mut seen = [
        crate::catalog_index::PathIndex::default(),
        crate::catalog_index::PathIndex::default(),
    ];
    for candidate in candidates {
        if seen[usize::from(candidate.bound)].insert(&candidate.identity, &[])? {
            identities
                .entry(candidate.name.clone())
                .or_default()
                .push(candidate);
        }
    }
    let mut packages = Vec::new();
    let mut provenance = Vec::new();
    let mut invalid = Vec::new();
    let incomplete_workspace = diagnostics.iter().any(|fact| {
        matches!(
            fact,
            SkillDiagnostic::SourceRootInvalid {
                source: SkillSource::Workspace,
                ..
            }
        )
    });
    for (name, mut candidates) in identities {
        let winner = candidates.remove(0);
        let mut shadowed = Vec::new();
        let mut duplicates = vec![winner.location.clone()];
        for loser in candidates
            .into_iter()
            .filter(|candidate| candidate.package.is_some())
        {
            if winner.source == loser.source {
                duplicates.push(loser.location.clone());
            } else {
                diagnostics.push(SkillDiagnostic::Shadowed {
                    name: name.clone(),
                    effective_source: winner.source,
                    effective_location: winner.location.clone(),
                    shadowed_source: loser.source,
                    shadowed_location: loser.location.clone(),
                });
            }
            shadowed.push(ShadowedSkill {
                source: loser.source,
                location: loser.location,
            });
        }
        if duplicates.len() > 1 {
            diagnostics.push(SkillDiagnostic::DuplicateIdentity {
                source: winner.source,
                name: name.clone(),
                packages: duplicates,
            });
        }
        shadowed.sort();
        let record = SkillProvenance {
            name,
            source: winner.source,
            location: winner.location,
            shadowed,
            plugin: None,
        };
        if let Some(package) = winner
            .package
            .filter(|_| !incomplete_workspace || winner.source == SkillSource::Workspace)
        {
            packages.push(package);
            provenance.push(record);
        } else {
            invalid.push(record);
        }
    }
    diagnostics.sort();
    diagnostics.dedup();
    Ok(SkillDiscoveryOutcome {
        observed_workspace: Arc::default(),
        invalid,
        roots: Vec::new(),
        packages,
        provenance,
        diagnostics,
    })
}

fn invalid_collection(
    root: &AutomaticSkillRoot,
    reason: impl std::fmt::Display,
) -> SkillDiagnostic {
    SkillDiagnostic::SourceRootInvalid {
        source: root.source,
        root: root.root.display().to_string(),
        detail: reason.to_string(),
    }
}

#[derive(Clone, Copy)]
enum CollectionView<'a> {
    Native,
    BoundWorkspace(&'a Client<'a>),
    BoundUser,
}

enum Inspection<'a> {
    Header(Vec<u8>, Option<FileMetadata>),
    Checked(&'a Marker),
}

#[allow(
    clippy::too_many_lines,
    reason = "the collection source owns discovery, diagnostics and the offered paths"
)]
fn collect_automatic_source(
    root: &AutomaticSkillRoot,
    diagnostics: &mut Vec<SkillDiagnostic>,
    cancellation: &rustx_transcript::runtime::cancellation::CancellationSignal,
    view: CollectionView<'_>,
) -> io::Result<Vec<Candidate>> {
    let bound = matches!(view, CollectionView::BoundWorkspace(_));
    let user = matches!(view, CollectionView::BoundUser);
    let (tree, capture): (&dyn SkillTree, _) = match view {
        CollectionView::BoundWorkspace(client) => (client, client.capture.as_ref()),
        _ => (&Native, None),
    };
    let source = root.source;
    tree.observe(&root.root);
    let collection = match tree.entry(&root.root) {
        Ok(Some(entry)) if entry.kind == EntryKind::Directory => tree.canonical(&root.root),
        Ok(None) => {
            diagnostics.push(SkillDiagnostic::SourceRootMissing {
                source,
                root: root.root.display().to_string(),
            });
            return Ok(Vec::new());
        }
        Ok(Some(_)) => {
            diagnostics.push(invalid_collection(
                root,
                "Skill collection is not a directory",
            ));
            return Ok(Vec::new());
        }
        Err(error) => Err(error),
    }
    .and_then(|directory| {
        let mut files = crate::catalog_index::PathIndex::default();
        rustx_packages::skills::discovery::visit_from(
            &directory,
            cancellation,
            tree,
            &mut |event| {
                match event {
                    rustx_packages::skills::discovery::Discovery::File(file) => {
                        files.insert(file, &[])?;
                    }
                    rustx_packages::skills::discovery::Discovery::Inaccessible(path) => {
                        diagnostics.push(SkillDiagnostic::SourceRootInvalid {
                            source,
                            root: path.display().to_string(),
                            detail: "directory access denied".into(),
                        });
                    }
                    _ => {}
                }
                Ok(())
            },
        )?;
        Ok((files, directory))
    });
    let (files, collection_root) = match collection {
        Ok(result) => result,
        Err(error) => {
            let budget_exceeded = error.get_ref().is_some_and(
                <dyn std::error::Error + Send + Sync>::is::<
                    rustx_packages::skills::discovery::CollectionLimit,
                >,
            );
            if bound && !budget_exceeded && error.kind() != io::ErrorKind::PermissionDenied {
                return Err(error);
            }
            diagnostics.push(invalid_collection(root, error));
            return Ok(Vec::new());
        }
    };
    let mut candidates = Vec::new();
    let mut seen = crate::catalog_index::PathIndex::default();
    let mut remaining = rustx_execution_protocol::skills::MAX_SKILL_BYTES;
    for (index, file) in files.iter().enumerate() {
        rustx_packages::package_io::check_cancelled(cancellation)?;
        if index >= rustx_execution_protocol::skills::MAX_PACKAGE_ENTRIES {
            diagnostics.push(invalid_collection(root, "Skill candidate limit exceeded"));
            return Ok(Vec::new());
        }
        let file = file?;
        tree.observe(&file);
        let canonical = match tree.canonical(&file) {
            Ok(canonical) => canonical,
            Err(error) => {
                diagnostics.push(invalid_collection(root, error));
                continue;
            }
        };
        tree.observe(&canonical);
        if !user && seen.get(&canonical)?.is_some() {
            continue;
        }
        let Some(key) = (if file
            .file_name()
            .is_some_and(|name| name == SKILL_MARKDOWN_FILE)
        {
            file.parent().and_then(Path::file_name)
        } else {
            file.file_stem()
        }) else {
            continue;
        };
        let fallback_name = key.to_string_lossy().into_owned();
        // Bound User locations cross filesystem namespaces. Retain only their
        // collection-relative spelling in the catalog until Client projection.
        let logical = if user {
            file.strip_prefix(&collection_root)
                .map_err(io::Error::other)?
        } else {
            &file
        };
        let location = logical.display().to_string();
        let location_for_tools = if bound { &canonical } else { logical };
        let mut client_revision = None;
        let markers = capture.filter(|_| canonical == file);
        let inspected = if let Some(marker) = markers.and_then(|cache| cache.marker(&file)) {
            Ok(Inspection::Checked(marker))
        } else if user {
            bound_user_frontmatter(&file, cancellation)
                .map(|(header, stamp)| Inspection::Header(header, stamp))
        } else {
            tree.frontmatter(&canonical, cancellation, &mut client_revision)
                .map(|header| Inspection::Header(header, None))
        };
        let inspected = match inspected {
            Err(error)
                if SkillMarkerChanged::matches(&error)
                    || error.kind() == io::ErrorKind::Interrupted =>
            {
                return Err(error);
            }
            inspected => inspected,
        };
        let identity = if inspected.as_ref().err().is_some_and(|error| {
            error
                .get_ref()
                .is_some_and(<dyn std::error::Error + Send + Sync>::is::<SkillMarkerNotRegular>)
        }) {
            file.clone()
        } else {
            canonical.clone()
        };
        if !seen.insert(&identity, &[])? {
            continue;
        }
        let bytes = match &inspected {
            Ok(Inspection::Checked(marker)) => marker.bytes,
            Ok(Inspection::Header(header, _)) => header.len() as u64,
            Err(_) => 0,
        };
        let Some(rest) = remaining.checked_sub(bytes) else {
            diagnostics.push(invalid_collection(root, "Skill metadata budget exceeded"));
            return Ok(Vec::new());
        };
        remaining = rest;
        let mut candidate = Candidate {
            source,
            name: fallback_name.clone(),
            location: location.clone(),
            offered: file.clone(),
            identity,
            package: None,
            bound,
        };
        let result = match inspected {
            Ok(Inspection::Checked(marker)) => {
                candidate.name.clone_from(&marker.package.definition.name);
                Ok((marker.package.clone(), marker.warnings.clone()))
            }
            Ok(Inspection::Header(header, revision)) => discover_package(
                location_for_tools,
                &file,
                &canonical,
                &mut candidate.name,
                source,
                &header,
            )
            .map(|(mut package, warnings)| {
                package.marker_revision = revision;
                package.client_revision = client_revision.take();
                (package, warnings)
            }),
            Err(error)
                if bound
                    && !matches!(
                        error.kind(),
                        io::ErrorKind::InvalidData | io::ErrorKind::PermissionDenied
                    ) =>
            {
                return Err(error);
            }
            Err(error) => Err(SkillPackageError::MalformedFrontmatter {
                directory: fallback_name.clone(),
                detail: error.to_string(),
            }),
        };
        match result {
            Ok((package, warnings)) => {
                if let Some(markers) = markers {
                    markers.retain(
                        &file,
                        Marker {
                            package: package.clone(),
                            warnings: warnings.clone(),
                            bytes,
                        },
                    );
                }
                diagnostics.extend(warnings.into_iter().map(|detail| {
                    SkillDiagnostic::PackageWarning {
                        source,
                        package: location.clone(),
                        detail,
                    }
                }));
                candidate.package = Some(package);
            }
            Err(cause) => diagnostics.push(SkillDiagnostic::PackageInvalid {
                source,
                package: location,
                revision: if bound {
                    client_revision.map(|proof| proof.revision)
                } else {
                    marker_stamp(&canonical)
                },
                cause,
            }),
        }
        candidates.push(candidate);
    }
    Ok(candidates)
}

pub(crate) fn marker_stamp(path: &Path) -> Option<String> {
    let stat = nix::sys::stat::stat(path).ok()?;
    Some(FileMetadata::stat(&stat).ok()?.revision)
}

fn discover_package(
    path: &Path,
    offered: &Path,
    canonical: &Path,
    key: &mut String,
    source: SkillSource,
    header: &[u8],
) -> Result<(SkillPackage, Vec<String>), SkillPackageError> {
    let location = path
        .to_str()
        .ok_or_else(|| SkillPackageError::UnrepresentableRoot {
            path: path.to_string_lossy().into_owned(),
        })?
        .to_owned();
    let directory_name = key.clone();
    let malformed = |detail| SkillPackageError::MalformedFrontmatter {
        directory: directory_name.clone(),
        detail,
    };
    let markdown = String::from_utf8_lossy(header);
    let mut frontmatter = parse_frontmatter(&markdown).map_err(malformed)?;
    if frontmatter.name.is_empty() {
        frontmatter.name.clone_from(key);
    } else {
        key.clone_from(&frontmatter.name);
    }
    if frontmatter.description.trim().is_empty() {
        return Err(SkillPackageError::InvalidDescription {
            directory: directory_name.clone(),
            detail: "description must be a non-empty string".to_owned(),
        });
    }

    let mut warnings = Vec::new();
    if let Err(detail) = validate_skill_name(&frontmatter.name) {
        warnings.push(detail);
    }
    if frontmatter.description.encode_utf16().count() > MAX_SKILL_DESCRIPTION_CHARS {
        warnings.push(format!(
            "description exceeds {MAX_SKILL_DESCRIPTION_CHARS} characters"
        ));
    }

    let version_id = definition_version_id(&frontmatter);
    Ok((
        SkillPackage {
            id: SkillId::new(frontmatter.name.clone()),
            version_id,
            plugin: None,
            definition: frontmatter.into(),
            location,
            offered_source: offered.to_owned(),
            instruction_source: canonical.to_path_buf(),
            source,
            marker_revision: None,
            client_revision: None,
            enabled_by_host: false,
            client_lease: None,
        },
        warnings,
    ))
}

pub(crate) fn validate_skill_name(name: &str) -> Result<(), String> {
    let count = name.encode_utf16().count();
    if !(1..=MAX_SKILL_NAME_CHARS).contains(&count) {
        return Err(format!(
            "name length must be 1-{MAX_SKILL_NAME_CHARS} characters, got {count}"
        ));
    }
    if name.starts_with('-') || name.ends_with('-') {
        return Err("name must not start or end with a hyphen".to_owned());
    }
    if name.contains("--") {
        return Err("name must not contain consecutive hyphens".to_owned());
    }
    if !name.chars().all(|character| {
        character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
    }) {
        return Err("name may contain only lowercase letters, numbers, and hyphens".to_owned());
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
struct Frontmatter {
    name: String,
    description: String,
    metadata: BTreeMap<String, serde_json::Value>,
    license: Option<String>,
    compatibility: Option<String>,
    allowed_tools: Option<String>,
    disable_model_invocation: bool,
}

pub(crate) fn parse_frontmatter_yaml(markdown: &str) -> Result<serde_yaml_ng::Value, String> {
    let markdown = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    let normalized;
    let markdown = if markdown.contains('\r') {
        normalized = markdown.replace("\r\n", "\n").replace('\r', "\n");
        normalized.as_str()
    } else {
        markdown
    };
    let remainder = markdown
        .strip_prefix("---")
        .ok_or("SKILL.md must start with a YAML frontmatter block")?;
    let closing = remainder
        .find("\n---")
        .ok_or("SKILL.md frontmatter is missing its closing delimiter")?;
    let yaml = remainder.get(1..closing).unwrap_or_default();
    serde_yaml_ng::from_str(yaml).map_err(|error| format!("frontmatter is not valid YAML: {error}"))
}

fn parse_frontmatter(markdown: &str) -> Result<Frontmatter, String> {
    let value = parse_frontmatter_yaml(markdown)?;
    let string = |key| value[key].as_str().map(str::to_owned);
    let metadata = value["metadata"]
        .as_mapping()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| {
            Some((key.as_str()?.to_owned(), serde_json::to_value(value).ok()?))
        })
        .collect();
    Ok(Frontmatter {
        name: string("name").unwrap_or_default(),
        description: string("description").unwrap_or_default(),
        metadata,
        license: string("license"),
        compatibility: string("compatibility"),
        allowed_tools: string("allowed-tools"),
        disable_model_invocation: value["disable-model-invocation"].as_bool() == Some(true),
    })
}

#[cfg(test)]
mod frontmatter_tests {
    use std::io;
    use std::path::{Path, PathBuf};

    use crate::skills::diagnostics::SkillDiagnostic;
    use crate::skills::{SkillDiagnosticSeverity, SkillSnapshot};
    use crate::tools::Workspace;
    use rustx_packages::skills::source::automatic_skill_roots;
    use {
        super::{
            SkillDiscovery, SkillDiscoveryConfig, SkillMarkerChanged, SkillPackage,
            bound_user_frontmatter, capture_user_skills, parse_frontmatter,
        },
        rustx_packages::skills::source::{AutomaticSkillRoot, SkillSource},
    };

    #[test]
    fn collection_root_limit_remedy_is_distinct_from_named_and_standalone_skills() {
        let collection = Path::new("/host/rustx/.agents/skills");
        for (marker, root) in [
            (collection.join("SKILL.md"), true),
            (collection.join("guide/SKILL.md"), false),
            (collection.join("NAME.md"), false),
            (collection.join("guide/NAME.md"), false),
            (PathBuf::from("/other/collection/SKILL.md"), false),
        ] {
            let error = super::SkillColdCopyLimit::io_error(
                io::ErrorKind::FileTooLarge,
                marker.clone(),
                collection,
                "exceeds the active limit of 16384 entries",
            );
            let limit = super::SkillColdCopyLimit::in_error(&error).unwrap();
            assert_eq!(limit.marker(), marker);
            let message = error.to_string();
            assert!(message.contains("16384 entries"));
            assert!(message.contains(marker.to_str().unwrap()));
            assert!(message.contains(collection.join(".ignore").to_str().unwrap()));
            if root {
                assert!(
                    message.contains(
                        "Move SKILL.md and its attachments into a named package directory"
                    )
                );
                assert!(message.contains("then exclude that directory"));
                assert!(message.contains("or remove the oversized package from the collection"));
                assert!(
                    limit
                        .correction()
                        .starts_with("Move SKILL.md and its attachments")
                );
                assert!(message.ends_with(limit.correction()));
                assert!(!message.contains("Exclude this package"));
            } else {
                assert!(message.contains(
                    "Exclude this package in the Host User Skills collection .ignore file"
                ));
                assert!(!message.contains("Move SKILL.md"));
                assert_eq!(
                    limit.correction(),
                    "exclude the package in the Host User Skills collection .ignore"
                );
            }
        }
    }

    #[test]
    fn bound_user_catalog_uses_client_path_without_injecting_the_body() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("rustx/.agents/skills");
        let package = root.join("example");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("SKILL.md"),
            "---\nname: example\ndescription: A useful example\n---\nsecret body sentinel\n",
        )
        .unwrap();
        let mut discovered = SkillDiscovery::user_root(root).discover();
        let host = PathBuf::from(discovered.packages[0].location());
        let client =
            PathBuf::from("/client/rustx/.agents/skills/.rustx-sync/version/data/SKILL.md");
        let mut preprojected = discovered.clone();
        preprojected
            .project_user_locations(
                Path::new("/client/rustx/.agents/skills"),
                &std::collections::BTreeMap::from([(
                    PathBuf::from("example/SKILL.md"),
                    PathBuf::from("/client/rustx/.agents/skills/example/SKILL.md"),
                )]),
            )
            .unwrap();
        preprojected
            .project_user_locations(
                Path::new("/client/rustx/.agents/skills"),
                &std::collections::BTreeMap::from([(
                    PathBuf::from("example/SKILL.md"),
                    client.clone(),
                )]),
            )
            .unwrap();
        discovered
            .project_user_locations(
                Path::new("/client/rustx/.agents/skills"),
                &std::collections::BTreeMap::from([(
                    PathBuf::from("example/SKILL.md"),
                    client.clone(),
                )]),
            )
            .unwrap();
        assert_eq!(preprojected, discovered);
        assert_eq!(Path::new(discovered.packages[0].location()), client);
        assert_eq!(discovered.packages[0].instruction_source(), host);
        let snapshot = crate::skills::SkillSnapshot::from_discovery(discovered);
        let catalog = rustx_transcript::context::code_mode::render_skill_catalog(
            snapshot.catalog_entries(),
            rustx_transcript::context::code_mode::SkillReadTool::Read,
        );
        assert!(catalog.contains("A useful example"));
        assert!(catalog.contains(client.to_str().unwrap()));
        assert!(!catalog.contains("secret body sentinel"));
    }

    fn write_skill(root: &Path, name: &str, description: &str, extra: &str) {
        let directory = root.join(name);
        std::fs::create_dir_all(&directory).expect("skill directory");
        std::fs::write(
            directory.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}{extra}\n---\nbody\n"),
        )
        .expect("skill file");
        std::fs::write(directory.join("references.md"), "reference\n")
            .expect("skill supporting resource");
    }

    /// One isolated filesystem fixture.
    ///
    /// The returned base is the **canonical** temporary root, and every root a
    /// test derives from it is therefore spelled the way discovery publishes
    /// it. That matters on hosts whose temporary directory is itself an alias
    /// (macOS hands out `/var/folders/...` for `/private/var/folders/...`):
    /// discovery canonicalizes every admitted package root exactly once, at
    /// the filesystem authority boundary, so a test comparing against the
    /// pre-canonical spelling would be asserting a host alias rather than the
    /// contract. `TempDir` still owns cleanup through the returned handle.
    fn workspace_fixture() -> (tempfile::TempDir, PathBuf, Workspace) {
        let directory = tempfile::tempdir().expect("temporary root");
        let base = directory
            .path()
            .canonicalize()
            .expect("canonical temporary root");
        let workspace_root = base.join("workspace");
        std::fs::create_dir_all(&workspace_root).expect("workspace");
        std::fs::write(workspace_root.join(".git"), "").unwrap();
        let workspace = Workspace::new(&workspace_root).expect("workspace");
        (directory, base, workspace)
    }

    fn automatic(roots: &[(SkillSource, PathBuf)]) -> SkillDiscoveryConfig {
        SkillDiscoveryConfig {
            automatic: roots
                .iter()
                .map(|(source, root)| AutomaticSkillRoot {
                    source: *source,
                    root: root.clone(),
                })
                .collect(),
        }
    }

    fn names(packages: &[SkillPackage]) -> Vec<&str> {
        packages.iter().map(SkillPackage::name).collect()
    }

    #[test]
    fn accepts_lf_and_crlf_delimiter_lines() {
        let lf = parse_frontmatter("---\nname: pdf\ndescription: test\n---\nbody\n")
            .expect("LF frontmatter");
        assert_eq!(lf.name, "pdf");
        let crlf = parse_frontmatter("---\r\nname: pdf\r\ndescription: test\r\n---\r\nbody\r\n")
            .expect("CRLF frontmatter");
        assert_eq!(crlf.description, "test");
    }

    #[test]
    fn requires_delimiters_and_accepts_a_closing_prefix() {
        assert!(parse_frontmatter("name: pdf\n---\nbody\n").is_err());
        assert!(parse_frontmatter("---\nname: pdf\ndescription: test\n---oops\nbody\n").is_ok());
        assert!(parse_frontmatter("---\nname: pdf\ndescription: test\nbody\n").is_err());
    }

    #[test]
    fn delimiter_text_inside_a_quoted_scalar_is_not_a_boundary() {
        let parsed = parse_frontmatter(
            "---\nname: pdf\ndescription: 'text --- remains scalar'\n---\nbody\n",
        )
        .expect("quoted scalar");
        assert_eq!(parsed.description, "text --- remains scalar");
    }

    #[test]
    fn rustx_collections_discover_recursively_without_importing_other_roots() {
        let (_temp, base, workspace) = workspace_fixture();
        let home = base.join("home");
        let project = workspace.root().join("src/project");
        let local = project.join(".agents/skills");
        let global = home.join("rustx/.agents/skills");
        write_skill(&global, "global", "Global", "");
        write_skill(&global, "duplicate", "Global duplicate", "");
        write_skill(&local.join("team"), "duplicate", "Workspace duplicate", "");
        write_skill(
            &local.join("team/duplicate"),
            "asset",
            "Inside a package",
            "",
        );
        write_skill(
            &workspace.root().join(".agents/skills"),
            "ancestor",
            "Ancestor",
            "",
        );
        write_skill(&home.join(".agents/skills"), "shared", "Shared home", "");
        write_skill(&home.join(".pi/agent/skills"), "user-pi", "User Pi", "");
        write_skill(&project.join(".pi/skills"), "project-pi", "Project Pi", "");
        write_skill(&local, "ignored", "Ignored", "");
        std::fs::write(local.join(".fdignore"), "ignored/\n").unwrap();
        for (root, name) in [(&local, "workspace-root"), (&global, "global-root")] {
            std::fs::write(
                root.join("guide.md"),
                format!("---\nname: {name}\ndescription: Root instruction\n---\n"),
            )
            .unwrap();
            std::fs::create_dir_all(root.join("loose")).unwrap();
            std::fs::write(
                root.join("loose/guide.md"),
                "---\nname: nested\ndescription: Not a package marker\n---\n",
            )
            .unwrap();
        }

        let project = Workspace::new(project).unwrap();
        let outcome = SkillDiscovery::with_config(SkillDiscoveryConfig {
            automatic: automatic_skill_roots(Some(&home), project.root()),
        })
        .discover();
        assert_eq!(
            names(&outcome.packages),
            ["duplicate", "global", "global-root", "workspace-root"]
        );
        assert_eq!(outcome.packages[0].description(), "Workspace duplicate");
        assert!(
            outcome.packages[3]
                .location()
                .ends_with(".agents/skills/guide.md")
        );
        assert_eq!(
            names(&SkillDiscovery::user(&home).discover().packages),
            ["duplicate", "global", "global-root"]
        );
    }

    #[test]
    fn cfg280_missing_automatic_roots_are_benign_empty_sets() {
        let (_temp, base, workspace) = workspace_fixture();
        let home = base.join("home");
        let outcome = SkillDiscovery::with_config(SkillDiscoveryConfig {
            automatic: automatic_skill_roots(Some(&home), workspace.root()),
        })
        .discover();
        assert_eq!(
            outcome.packages,
            [] as [crate::skills::package::SkillPackage; 0]
        );
        assert_eq!(outcome.diagnostics.len(), 2);
        assert!(
            outcome
                .diagnostics
                .iter()
                .all(|fact| fact.severity() == SkillDiagnosticSeverity::Fact
                    && matches!(fact, SkillDiagnostic::SourceRootMissing { .. }))
        );
    }

    #[test]
    fn cfg280_one_malformed_package_never_suppresses_valid_ones() {
        let (_temp, _base, workspace) = workspace_fixture();
        let root = workspace.root().join(".agents/skills");
        write_skill(&root, "rust-review", "Review Rust", "");
        write_skill(&root, "debugging", "Debug", "");
        std::fs::create_dir_all(root.join("broken")).expect("broken package");
        std::fs::write(root.join("broken/SKILL.md"), "not frontmatter at all\n")
            .expect("broken SKILL.md");
        let outcome =
            SkillDiscovery::with_config(SkillDiscoveryConfig::workspace_root(root)).discover();
        assert_eq!(names(&outcome.packages), ["debugging", "rust-review"]);
        assert!(matches!(
            outcome.diagnostics.as_slice(),
            [SkillDiagnostic::PackageInvalid { package, .. }] if package.ends_with("broken/SKILL.md")
        ));
    }

    #[test]
    fn cfg280_workspace_shadows_global_independently_of_configured_order() {
        let (_temp, base, workspace) = workspace_fixture();
        let home = base.join("home");
        write_skill(&home.join(".agents/skills"), "foo", "Global foo", "");
        write_skill(
            &workspace.root().join(".agents/skills"),
            "foo",
            "Workspace foo",
            "",
        );
        let global = (SkillSource::User, home.join(".agents/skills"));
        let project = (
            SkillSource::Workspace,
            workspace.root().join(".agents/skills"),
        );
        let forward =
            SkillDiscovery::with_config(automatic(&[global.clone(), project.clone()])).discover();
        let reversed = SkillDiscovery::with_config(automatic(&[project, global])).discover();
        assert_eq!(forward, reversed);
        assert_eq!(names(&forward.packages), ["foo"]);
        assert_eq!(forward.packages[0].description(), "Workspace foo");
        assert_eq!(forward.packages[0].source(), SkillSource::Workspace);
        let provenance = &forward.provenance[0];
        assert_eq!(provenance.source, SkillSource::Workspace);
        assert_eq!(provenance.shadowed.len(), 1);
        assert_eq!(provenance.shadowed[0].source, SkillSource::User);
        assert!(
            provenance.shadowed[0]
                .location
                .starts_with(home.join(".agents/skills").to_str().expect("utf-8 home"))
        );
        assert!(matches!(
            forward.diagnostics.as_slice(),
            [SkillDiagnostic::Shadowed {
                effective_source: SkillSource::Workspace,
                shadowed_source: SkillSource::User,
                ..
            }]
        ));
    }

    #[test]
    fn bound_user_locations_publish_the_client_collection_and_retain_the_host_reader() {
        let (_temp, base, workspace) = workspace_fixture();
        let host = base.join("private-user/skills");
        let visible = Path::new("/client-home/rustx/.agents/skills");
        write_skill(&host, "guide", "Host guide", "");
        write_skill(&host, "shared", "Global version", "");
        let project = workspace.root().join(".agents/skills");
        write_skill(&project, "shared", "Workspace version", "");
        let mut outcome = SkillDiscovery::with_config(automatic(&[
            (SkillSource::User, host.clone()),
            (SkillSource::Workspace, project),
        ]))
        .discover();
        outcome
            .publish_user_paths(visible, |relative| Ok(visible.join(relative)))
            .unwrap();
        let guide = &outcome.packages[0];
        assert_eq!(Path::new(guide.location()), visible.join("guide/SKILL.md"));
        assert_eq!(guide.instruction_source(), host.join("guide/SKILL.md"));
        let provenance = &outcome.provenance[1];
        assert_eq!(provenance.source, SkillSource::Workspace);
        assert_eq!(
            Path::new(&provenance.shadowed[0].location),
            visible.join("shared/SKILL.md")
        );
        assert_eq!(
            outcome.diagnostics[0].severity(),
            SkillDiagnosticSeverity::Warning
        );
        assert!(outcome.roots.iter().any(|root| root.root == visible));
    }

    #[test]
    fn malformed_project_skill_reserves_user_identity() {
        let (_temp, base, workspace) = workspace_fixture();
        let global = base.join("home/.agents/skills");
        let project = workspace.root().join(".agents/skills");
        write_skill(&global, "foo", "Global foo", "");
        write_skill(&project, "foo", "Workspace foo", "");
        std::fs::write(project.join("foo/SKILL.md"), "malformed").unwrap();
        let outcome = SkillDiscovery::with_config(automatic(&[
            (SkillSource::User, global),
            (SkillSource::Workspace, project),
        ]))
        .discover();
        assert!(
            outcome.packages.is_empty(),
            "personal identity became active"
        );
        assert_eq!(outcome.invalid[0].name, "foo");
        assert_eq!(outcome.invalid[0].source, SkillSource::Workspace);
        assert_eq!(outcome.invalid[0].shadowed[0].source, SkillSource::User);
    }

    #[test]
    fn unknown_workspace_collection_withholds_user_keys_until_recovery() {
        let (_temp, base, workspace) = workspace_fixture();
        let global = base.join("home/.agents/skills");
        let project = workspace.root().join(".agents/skills");
        write_skill(&global, "foo", "Personal", "");
        std::fs::create_dir_all(project.parent().unwrap()).unwrap();
        std::fs::write(&project, "not a directory").unwrap();
        let discovery = SkillDiscovery::with_config(automatic(&[
            (SkillSource::User, global),
            (SkillSource::Workspace, project.clone()),
        ]));
        let incomplete = discovery.discover();
        assert!(
            incomplete.packages.is_empty(),
            "unexpected activation: {:?}",
            incomplete.packages
        );
        assert!(matches!(
            incomplete.diagnostics.as_slice(),
            [SkillDiagnostic::SourceRootInvalid { .. }]
        ));
        std::fs::remove_file(&project).unwrap();
        assert_eq!(names(&discovery.discover().packages), ["foo"]);
        std::fs::create_dir(&project).unwrap();
        let marker = project.join("foo.md");
        let package = project.join("foo");
        std::fs::create_dir_all(package.join("SKILL.md")).unwrap();
        let invalid = discovery.discover();
        assert!(
            invalid.packages.is_empty(),
            "unexpected skills: {:?}",
            invalid.packages
        );
        assert_eq!(invalid.invalid[0].name, "foo");
        std::fs::remove_dir_all(package).unwrap();
        std::fs::write(&marker, "malformed").unwrap();
        let broken = discovery.discover();
        assert!(
            broken.packages.is_empty(),
            "unexpected activation: {:?}",
            broken.packages
        );
        std::fs::write(&marker, "---\nname: foo\ndescription: Fixed\n---\n").unwrap();
        assert_eq!(
            discovery.discover().packages[0].source(),
            SkillSource::Workspace
        );
        std::fs::rename(&marker, project.join("bar.md")).unwrap();
        std::fs::write(project.join("bar.md"), "malformed").unwrap();
        assert_eq!(names(&discovery.discover().packages), ["foo"]);
    }

    #[test]
    fn bound_user_capture_rejects_linked_marker_without_refreshing_it() {
        let temp = tempfile::tempdir().unwrap();
        let collection = temp.path().join("skills");
        let package = collection.join("linked-marker");
        std::fs::create_dir_all(&package).unwrap();
        let instructions = temp.path().join("instructions.md");
        std::fs::write(
            &instructions,
            "---\nname: linked-marker\ndescription: Linked marker\n---\n",
        )
        .unwrap();
        let marker = package.join("SKILL.md");
        std::os::unix::fs::symlink(&instructions, &marker).unwrap();
        let signal = rustx_transcript::runtime::cancellation::CancellationSignal::new();
        let error = bound_user_frontmatter(&marker, &signal).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(!SkillMarkerChanged::matches(&error));
        let captured = capture_user_skills(&collection, &signal).unwrap();
        assert_eq!(captured.candidates.len(), 1);
        assert!(captured.candidates[0].package.is_none());
        assert!(matches!(
            captured.diagnostics.as_slice(),
            [SkillDiagnostic::PackageInvalid { .. }]
        ));
    }

    #[test]
    fn rejected_bound_marker_never_hides_its_real_definition_in_either_sort_order() {
        for (linked_name, real_name) in [("aaa-linked", "zzz-real"), ("zzz-linked", "aaa-real")] {
            let temp = tempfile::tempdir().unwrap();
            let collection = temp.path().join("skills");
            write_skill(&collection, real_name, "Real definition", "");
            let real_marker = collection.join(real_name).join("SKILL.md");
            let linked = collection.join(linked_name);
            std::fs::create_dir(&linked).unwrap();
            std::os::unix::fs::symlink(&real_marker, linked.join("SKILL.md")).unwrap();
            std::os::unix::fs::symlink(collection.join(real_name), collection.join("zzzz-alias"))
                .unwrap();
            let captured = capture_user_skills(
                &collection,
                &rustx_transcript::runtime::cancellation::CancellationSignal::new(),
            )
            .unwrap();
            assert_eq!(captured.candidates.len(), 2, "{linked_name}");
            assert_eq!(
                captured
                    .candidates
                    .iter()
                    .filter(|candidate| candidate.package.is_some())
                    .count(),
                1
            );
            let outcome =
                super::resolve_first_candidate_per_name(captured.candidates, captured.diagnostics)
                    .unwrap();
            assert_eq!(names(&outcome.packages), [real_name], "{linked_name}");
            assert_eq!(outcome.invalid.len(), 1);
            assert_eq!(
                outcome.invalid[0].location,
                format!("{linked_name}/SKILL.md")
            );
            assert!(
                matches!(outcome.diagnostics.as_slice(), [SkillDiagnostic::PackageInvalid { package, .. }]
                if package == &format!("{linked_name}/SKILL.md"))
            );
        }
    }

    #[test]
    fn bound_user_capture_accepts_package_directory_alias_and_standalone_file_alias() {
        let temp = tempfile::tempdir().unwrap();
        let collection = temp.path().join("skills");
        let external = temp.path().join("external");
        write_skill(&external, "guide", "Guide", "");
        std::fs::create_dir(&collection).unwrap();
        std::os::unix::fs::symlink(external.join("guide"), collection.join("guide")).unwrap();
        let instructions = temp.path().join("standalone.md");
        std::fs::write(
            &instructions,
            "---\nname: standalone\ndescription: Standalone\n---\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(&instructions, collection.join("standalone.md")).unwrap();
        std::os::unix::fs::symlink(&instructions, collection.join("zzzz-standalone.md")).unwrap();
        let captured = capture_user_skills(
            &collection,
            &rustx_transcript::runtime::cancellation::CancellationSignal::new(),
        )
        .unwrap();
        assert_eq!(captured.candidates.len(), 2);
        assert!(captured.candidates.iter().all(|candidate| {
            candidate
                .package
                .as_ref()
                .is_some_and(|package| package.marker_revision.is_some())
        }));
        assert_eq!(captured.diagnostics, [] as [SkillDiagnostic; 0]);
    }

    #[test]
    fn discovery_follows_external_symlinks_and_dedupes_aliases() {
        let (_temp, base, workspace) = workspace_fixture();
        let root = workspace.root().join(".agents/skills");
        write_skill(&root, "valid", "Valid", "");
        write_skill(&base, "external", "Outside Workspace", "");
        std::os::unix::fs::symlink(root.join("valid"), root.join("alias")).unwrap();
        std::os::unix::fs::symlink(base.join("external"), root.join("external")).unwrap();
        std::os::unix::fs::symlink(&root, root.join("cycle")).unwrap();
        std::os::unix::fs::symlink(base.join("missing"), root.join("broken")).unwrap();
        let linked = root.join("linked-file");
        std::fs::create_dir(&linked).unwrap();
        let instruction = base.join("standalone.md");
        std::fs::write(
            &instruction,
            "---\nname: linked-file\ndescription: File link\n---\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(&instruction, linked.join("SKILL.md")).unwrap();
        let outcome =
            SkillDiscovery::with_config(SkillDiscoveryConfig::workspace_root(root.clone()))
                .discover();
        assert_eq!(
            names(&outcome.packages),
            ["external", "linked-file", "valid"]
        );
        assert_eq!(
            Path::new(outcome.packages[0].location()),
            root.join("external/SKILL.md")
        );
        assert_eq!(
            Path::new(outcome.packages[1].location()),
            linked.join("SKILL.md")
        );
        assert_eq!(outcome.packages[1].instruction_source(), instruction);
        assert_eq!(
            outcome.diagnostics,
            [] as [crate::skills::diagnostics::SkillDiagnostic; 0]
        );
    }

    #[test]
    fn cfg280_an_unusable_source_root_excludes_only_that_source() {
        let (_temp, base, workspace) = workspace_fixture();
        let home = base.join("home");
        std::fs::create_dir_all(home.join(".agents")).expect("home agents");
        std::fs::write(home.join(".agents/skills"), "not a directory").expect("file root");
        write_skill(&workspace.root().join(".agents/skills"), "zeta", "Zeta", "");
        let outcome = SkillDiscovery::with_config(automatic(&[
            (SkillSource::User, home.join(".agents/skills")),
            (
                SkillSource::Workspace,
                workspace.root().join(".agents/skills"),
            ),
        ]))
        .discover();
        assert_eq!(names(&outcome.packages), ["zeta"]);
        assert!(matches!(
            outcome.diagnostics.as_slice(),
            [SkillDiagnostic::SourceRootInvalid {
                source: SkillSource::User,
                ..
            }]
        ));
    }

    #[test]
    fn discovery_merges_roots_in_deterministic_identity_order() {
        let (_temp, base, workspace) = workspace_fixture();
        let user_agents = base.join("user/.agents/skills");
        let project_agents = workspace.root().join(".agents/skills");

        write_skill(&project_agents, "zeta", "Zeta", "");
        write_skill(&user_agents, "alpha", "Alpha", "");
        write_skill(&user_agents, "middle", "Middle", "");

        let outcome = SkillDiscovery::with_config(SkillDiscoveryConfig {
            automatic: vec![
                AutomaticSkillRoot {
                    source: SkillSource::Workspace,
                    root: project_agents,
                },
                AutomaticSkillRoot {
                    source: SkillSource::User,
                    root: user_agents,
                },
            ],
        })
        .discover();
        assert_eq!(names(&outcome.packages), vec!["alpha", "middle", "zeta"]);
    }

    #[test]
    fn cfg280_the_legacy_config_relative_skill_root_is_never_read() {
        let (_temp, base, workspace) = workspace_fixture();
        let home = base.join("home");
        let legacy = home.join(".config/rustx/skills/ignored/SKILL.md");
        std::fs::create_dir_all(legacy.parent().expect("parent")).expect("legacy root");
        std::fs::write(
            &legacy,
            "unrelated legacy user bytes; not valid frontmatter",
        )
        .expect("legacy bytes");
        let outcome = SkillDiscovery::with_config(SkillDiscoveryConfig {
            automatic: automatic_skill_roots(Some(&home), workspace.root()),
        })
        .discover();
        assert_eq!(
            outcome.packages,
            [] as [crate::skills::package::SkillPackage; 0]
        );
        assert_eq!(
            std::fs::read_to_string(legacy).expect("legacy bytes preserved"),
            "unrelated legacy user bytes; not valid frontmatter"
        );
    }

    /// Path identity: every **admitted** location is the canonical host path,
    /// whatever spelling the caller configured.
    ///
    /// This is the platform-independent statement of the contract a host alias
    /// exposes. macOS hands out `/var/folders/...` for `/private/var/...`, so
    /// on that host a tempdir-derived root reaches discovery pre-aliased; here
    /// the alias is constructed explicitly with a symlinked *ancestor*, so the
    /// same semantics are proven identically on every platform. Discovery
    /// canonicalizes once, at the filesystem authority boundary, and every
    /// published location — the effective package, its provenance, and the
    /// provenance of the package it shadowed — is that canonical path. Nothing
    /// downstream may re-resolve a published path and reach a different file.
    #[cfg(unix)]
    #[test]
    fn cfg280_admitted_locations_are_canonical_whatever_spelling_is_configured() {
        let (_temp, base, workspace) = workspace_fixture();
        let home = base.join("home");
        write_skill(&home.join(".agents/skills"), "foo", "Global foo", "");
        write_skill(
            &workspace.root().join(".agents/skills"),
            "foo",
            "Workspace foo",
            "",
        );
        // An aliased spelling of the very same global root: `alias` is a
        // symlink to `home`, so `alias/.agents/skills` is a real directory
        // reached through a link, exactly like macOS's `/var` alias.
        let alias = base.join("alias");
        std::os::unix::fs::symlink(&home, &alias).expect("home alias");
        let canonical = SkillDiscovery::with_config(automatic(&[
            (SkillSource::User, home.join(".agents/skills")),
            (
                SkillSource::Workspace,
                workspace.root().join(".agents/skills"),
            ),
        ]))
        .discover();
        let aliased = SkillDiscovery::with_config(automatic(&[
            (SkillSource::User, alias.join(".agents/skills")),
            (
                SkillSource::Workspace,
                workspace.root().join(".agents/skills"),
            ),
        ]))
        .discover();
        assert_eq!(canonical, aliased);
        let expected_shadow = home
            .join(".agents/skills/foo/SKILL.md")
            .to_str()
            .expect("utf-8 home")
            .to_owned();
        for outcome in [&canonical, &aliased] {
            let provenance = &outcome.provenance[0];
            assert_eq!(provenance.source, SkillSource::Workspace);
            assert_eq!(
                provenance.location,
                workspace
                    .root()
                    .join(".agents/skills/foo/SKILL.md")
                    .to_str()
                    .expect("utf-8 workspace")
            );
            assert_eq!(provenance.shadowed.len(), 1);
            assert_eq!(provenance.shadowed[0].location, expected_shadow);
            assert_eq!(
                outcome.packages[0].location(),
                provenance.location,
                "the catalog publishes exactly the provenance location"
            );
        }
        assert!(
            !aliased.provenance[0].shadowed[0]
                .location
                .starts_with(alias.to_str().expect("utf-8 alias")),
            "an aliased ancestor must never reach a published location"
        );
    }

    #[test]
    fn skill_collections_keep_all_candidates_across_large_directories() {
        let (_temp, _base, workspace) = workspace_fixture();
        let root = workspace.root().join(".agents/skills");
        std::fs::create_dir_all(&root).unwrap();
        for index in 0..1025 {
            std::fs::write(root.join(format!(".ignored-{index}")), "").unwrap();
        }
        for index in 0..257 {
            write_skill(&root, &format!("guide-{index}"), "Guide", "");
        }
        let deep = (0..70).fold(root.clone(), |path, _| path.join("deep"));
        write_skill(&deep, "deep-guide", "Deep guide", "");
        let outcome =
            SkillDiscovery::with_config(SkillDiscoveryConfig::workspace_root(root)).discover();
        assert_eq!(outcome.packages.len(), 258);
        assert!(outcome.diagnostics.is_empty(), "{:?}", outcome.diagnostics);
    }

    #[test]
    fn hidden_skill_keeps_package_resources_for_progressive_disclosure() {
        let (_temp, _base, workspace) = workspace_fixture();
        let explicit = workspace.root().join(".agents/skills");
        write_skill(
            &explicit,
            "private-guide",
            "Private guide",
            "\ndisable-model-invocation: true",
        );
        let outcome =
            SkillDiscovery::with_config(SkillDiscoveryConfig::workspace_root(explicit)).discover();
        assert_eq!(outcome.packages.len(), 1);
        assert!(outcome.packages[0].disable_model_invocation());
        let snapshot = SkillSnapshot::from_discovery(outcome);
        assert_eq!(snapshot.packages().len(), 1);
        assert_eq!(snapshot.catalog_entries(), []);
        assert_eq!(snapshot.bindings().len(), 1);
        assert_eq!(snapshot.locations().len(), 1);
        assert!(
            snapshot
                .locations()
                .next()
                .unwrap()
                .ends_with("private-guide/SKILL.md")
        );
    }
}
