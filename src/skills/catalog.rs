//! The compact model-visible Skill catalog (M6).
//!
//! The catalog is rendered deterministically from the attempt's immutable
//! Skill snapshot. Each entry contains only the discovered `name`,
//! `description`, and the host path of the package's `SKILL.md`. `SKILL.md`
//! bodies, supporting resources, and dependency metadata never appear in the
//! catalog.
//!
//! The published location is a real host path, not a runtime-owned virtual
//! spelling. A Skill package is an ordinary directory whose `SKILL.md`
//! references its own scripts, references, and assets relatively; the model
//! resolves those references against the package directory and reaches them
//! through the same native Read, Bash, Grep, and Find semantics as any other
//! file. A virtual namespace would be understood by Read alone and would make
//! every Bash-executed Skill resource unreachable.
//!
//! The catalog never derives that path: [`crate::skills::SkillPackage`]
//! provides one absolute UTF-8 location at discovery time. Links inside the
//! collection keep their offered spelling for package-relative references.
//!
//! The catalog is an immutable capability snapshot. Its rendered guidance
//! enters the request-time Effective System Prompt through Context Assembly;
//! it is not canonical conversation history and is not carried by a
//! provider-request special channel.

use std::sync::Arc;

use crate::protocol::manifest::SkillBinding;
use crate::skills::diagnostics::{SkillDiagnostic, SkillProvenance};
use crate::skills::package::{SkillDiscoveryOutcome, SkillPackage};

use rustx_transcript::context::code_mode::SkillCatalogEntry;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct SkillCatalog {
    entries: Vec<SkillCatalogEntry>,
    binding_indices: Vec<usize>,
}

impl SkillCatalog {
    pub(crate) fn entries(&self) -> &[SkillCatalogEntry] {
        &self.entries
    }

    pub(crate) fn binding_index(&self, ordinal: usize) -> usize {
        self.binding_indices[ordinal]
    }
}

/// The immutable Skill snapshot of one capability set.
///
/// A discovery snapshot holds accepted packages; a one-shot child installs
/// only its already-frozen metadata and proven bindings, with no discoverable
/// package authority. Both forms hold the deterministically
/// ordered catalog metadata entries after Skill-level invocation filtering,
/// the deterministic `SkillId` + `SkillVersionId` bindings, the effective
/// source provenance of each identity, and the generation-scoped discovery
/// diagnostics. The entries are the one Skill-level model-visible set used
/// by capability projections. It is constructed once per candidate
/// preparation and never mutated.
///
/// Provenance and diagnostics are deliberately *beside* the catalog, not in
/// it: they explain the generation to inspection, and they never reach the
/// model.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SkillSnapshot {
    roots: Vec<rustx_packages::skills::source::AutomaticSkillRoot>,
    packages: Vec<Arc<SkillPackage>>,
    catalog: Arc<SkillCatalog>,
    bindings: Vec<SkillBinding>,
    provenance: Vec<SkillProvenance>,
    diagnostics: Vec<SkillDiagnostic>,
}

impl SkillSnapshot {
    pub(crate) fn from_frozen(
        mut entries: Vec<(SkillCatalogEntry, SkillBinding, SkillProvenance)>,
        roots: Vec<rustx_packages::skills::source::AutomaticSkillRoot>,
    ) -> Self {
        entries.sort_by(|left, right| left.0.name.cmp(&right.0.name));
        let (entries, bindings, provenance): (Vec<_>, Vec<_>, Vec<_>) =
            entries.into_iter().collect();
        Self {
            roots,
            catalog: Arc::new(SkillCatalog {
                binding_indices: (0..entries.len()).collect(),
                entries,
            }),
            bindings,
            provenance,
            packages: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    /// Freezes one complete discovery outcome, including its provenance and
    /// its typed generation-scoped diagnostics.
    #[must_use]
    pub fn from_discovery(outcome: SkillDiscoveryOutcome) -> Self {
        let SkillDiscoveryOutcome {
            roots,
            mut packages,
            provenance,
            diagnostics,
            ..
        } = outcome;
        packages.sort_by(|left, right| left.name().cmp(right.name()));
        let mut catalog = SkillCatalog::default();
        let mut bindings = Vec::with_capacity(packages.len());
        for package in &packages {
            if !package.disable_model_invocation() {
                catalog.binding_indices.push(bindings.len());
                catalog.entries.push(SkillCatalogEntry {
                    name: package.name().to_owned(),
                    description: package.description().to_owned(),
                    location: package.location().to_owned(),
                });
            }
            bindings.push(SkillBinding {
                skill_id: package.id().clone(),
                version_id: package.version_id().clone(),
            });
        }
        Self {
            roots,
            provenance,
            diagnostics,
            packages: packages.into_iter().map(Arc::new).collect(),
            bindings,
            catalog: Arc::new(catalog),
        }
    }

    pub(crate) fn model_catalog(&self, selected: Option<&[String]>) -> Arc<SkillCatalog> {
        let Some(names) = selected else {
            return self.catalog.clone();
        };
        if self.catalog.entries.iter().map(|e| &e.name).eq(names) {
            return self.catalog.clone();
        }
        let (entries, binding_indices) = self
            .catalog
            .entries
            .iter()
            .zip(&self.catalog.binding_indices)
            .filter(|(entry, _)| names.contains(&entry.name))
            .map(|(entry, &index)| (entry.clone(), index))
            .unzip();
        Arc::new(SkillCatalog {
            entries,
            binding_indices,
        })
    }

    /// The effective source provenance of every admitted identity, ordered
    /// by Skill name. Generation/inspection metadata, never model input.
    #[must_use]
    pub fn provenance(&self) -> &[SkillProvenance] {
        &self.provenance
    }

    /// The canonically ordered Skill diagnostics of this generation.
    ///
    /// They are computed once, with the generation, and are never re-emitted
    /// per model turn.
    #[must_use]
    pub fn diagnostics(&self) -> &[SkillDiagnostic] {
        &self.diagnostics
    }

    /// Collection roots frozen with this generation.
    #[must_use]
    pub fn roots(&self) -> &[rustx_packages::skills::source::AutomaticSkillRoot] {
        &self.roots
    }

    /// The accepted discovery packages, deterministically ordered by Skill name.
    /// Empty for a one-shot child, whose metadata and bindings are frozen directly.
    #[must_use]
    pub fn packages(&self) -> &[Arc<SkillPackage>] {
        &self.packages
    }

    /// The catalog metadata entries that pass Skill-level
    /// `disable-model-invocation` filtering, deterministically ordered by
    /// Skill name.
    #[must_use]
    pub fn catalog_entries(&self) -> &[SkillCatalogEntry] {
        self.catalog.entries()
    }

    /// The deterministic `SkillId` + `SkillVersionId` bindings, ordered by
    /// Skill name.
    #[must_use]
    pub fn bindings(&self) -> &[SkillBinding] {
        &self.bindings
    }

    /// The host `SKILL.md` locations of every accepted package, ordered by
    /// Skill name. Unlike the catalog, this covers packages hidden by
    /// `disable-model-invocation: true`.
    pub fn locations(&self) -> impl ExactSizeIterator<Item = &str> {
        self.provenance.iter().map(|entry| entry.location.as_str())
    }

    fn same_catalog(&self, other: &Self) -> bool {
        self.roots == other.roots
            && self.bindings == other.bindings
            && self.catalog == other.catalog
            && self.packages.len() == other.packages.len()
    }

    /// Whether two snapshots have the same **execution-semantic** Skill
    /// state.
    ///
    /// Skill identity/version bindings describe package provenance, while the
    /// published locations describe where the admitted packages currently
    /// live. Both facts are required for rediscovery to be a no-op: identical
    /// package content moved to another current root must replace the active
    /// snapshot rather than leave the catalog pointing at the old host path.
    ///
    /// This deliberately covers *only* what an execution can observe. It is
    /// therefore **not** sufficient to decide a publication no-op: a
    /// generation also publishes provenance and diagnostics, which explain
    /// facts no executable binding can express. Use
    /// [`Self::publication_equivalent`] for that decision.
    #[must_use]
    pub fn semantically_equivalent(&self, other: &Self) -> bool {
        self.same_catalog(other) && self.locations().eq(other.locations())
    }

    /// Whether two snapshots publish the **complete** same generation.
    ///
    /// A candidate is a true publication no-op only when both the executable
    /// Skill semantics and every generation-scoped Skill fact are unchanged:
    ///
    /// ```text
    /// publication_equivalent = semantically_equivalent
    ///                        + effective provenance
    ///                        + typed diagnostics
    /// ```
    ///
    /// The two extra dimensions are the reason this concept exists separately.
    /// Both of these rediscoveries leave the executable catalog untouched and
    /// must still publish a new generation:
    ///
    /// - a *diagnostics-only* change — a newly added malformed package
    ///   excludes itself, so the effective catalog is byte-identical while
    ///   the generation now owns a `package_invalid` fact;
    /// - a *provenance-only* change — a lower-precedence source starts
    ///   offering an identity the winner already owned, so the winner, its
    ///   bindings, and its location are unchanged while the generation now
    ///   owns shadowing provenance.
    ///
    /// Collapsing either into a no-op would leave inspection describing a
    /// filesystem state that no longer exists. Neither half is model-visible:
    /// they travel beside the catalog, never inside it.
    #[must_use]
    pub fn publication_equivalent(&self, other: &Self) -> bool {
        self.same_catalog(other)
            && self.provenance == other.provenance
            && self.diagnostics == other.diagnostics
    }
}

#[cfg(test)]
mod tests {
    use super::SkillSnapshot;
    use crate::skills::diagnostics::{ShadowedSkill, SkillDiagnostic, SkillProvenance};
    use crate::skills::package::{SkillDiscoveryOutcome, SkillPackageError};
    use rustx_packages::skills::source::SkillSource;

    fn snapshot(
        provenance: Vec<SkillProvenance>,
        diagnostics: Vec<SkillDiagnostic>,
    ) -> SkillSnapshot {
        SkillSnapshot::from_discovery(SkillDiscoveryOutcome {
            observed_workspace: std::sync::Arc::default(),
            invalid: Vec::new(),
            roots: Vec::new(),
            packages: Vec::new(),
            provenance,
            diagnostics,
        })
    }

    fn provenance(shadowed: Vec<ShadowedSkill>) -> Vec<SkillProvenance> {
        vec![SkillProvenance {
            name: "foo".to_owned(),
            source: SkillSource::Workspace,
            location: "/w/.agents/skills/foo/SKILL.md".to_owned(),
            shadowed,
            plugin: None,
        }]
    }

    #[test]
    fn cfg280_provenance_and_diagnostics_each_defeat_a_publication_noop() {
        let base = snapshot(provenance(Vec::new()), Vec::new());
        let shadowing = snapshot(
            provenance(vec![ShadowedSkill {
                source: SkillSource::User,
                location: "/h/.agents/skills/foo/SKILL.md".to_owned(),
            }]),
            Vec::new(),
        );
        let diagnosed = snapshot(
            provenance(Vec::new()),
            vec![SkillDiagnostic::PackageInvalid {
                source: SkillSource::Workspace,
                package: "/w/.agents/skills/broken".to_owned(),
                revision: None,
                cause: SkillPackageError::MalformedFrontmatter {
                    directory: "broken".to_owned(),
                    detail: "invalid YAML".to_owned(),
                },
            }],
        );
        for changed in [&shadowing, &diagnosed] {
            assert!(
                base.semantically_equivalent(changed),
                "executable Skill semantics must be unchanged for this to prove anything"
            );
            assert!(
                !base.publication_equivalent(changed),
                "a generation-scoped Skill fact changed, so this is a real publication"
            );
            assert!(!changed.publication_equivalent(&base), "symmetric");
        }
        assert!(base.publication_equivalent(&snapshot(provenance(Vec::new()), Vec::new())));
    }
}
