//! Typed generation-scoped Skill discovery diagnostics (Issue #280).
//!
//! A Skill diagnostic is a **fact about one candidate generation**, not a log
//! line. It is computed once, during candidate resource-generation
//! construction, canonically ordered, and frozen into the generation's
//! [`SkillSnapshot`](crate::skills::SkillSnapshot). It is never re-derived or
//! re-emitted per model turn, and it never reaches the model-facing Skill
//! catalog.
//!
//! The type system distinguishes the causes #280 requires downstream
//! consumers to tell apart without string parsing:
//!
//! ```text
//! SourceRootMissing      an automatic root simply does not exist (benign)
//! SourceRootInvalid      an automatic root exists but cannot be scanned
//! PackageInvalid         one candidate failed Agent Skills validation
//! PackageWarning         one candidate loaded with a validation warning
//! DuplicateIdentity      one scope defines the same identity twice
//! Shadowed               a higher-precedence source won the same identity
//! ```
//!
//! A missing collection is an ordinary fact. A Workspace override is a
//! warning so operators can see which definition took precedence.

use crate::skills::package::SkillPackageError;
use rustx_packages::skills::source::SkillSource;

/// Whether one diagnostic reports an ordinary fact or a warning.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum SkillDiagnosticSeverity {
    /// Nothing was excluded; the generation simply records what it observed.
    Fact,
    /// A candidate or source had a problem during discovery.
    Warning,
}

/// One typed generation-scoped Skill discovery fact.
///
/// The variant declaration order, followed by the field order, **is** the
/// canonical diagnostic order: the derived [`Ord`] is the only sort key, so
/// no consumer can observe a filesystem-enumeration-dependent ordering.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum SkillDiagnostic {
    /// A fixed User or Workspace source root does not exist. This is the normal
    /// state of a machine without User Skills and is never a failure.
    SourceRootMissing {
        /// The source whose root is absent.
        source: SkillSource,
        /// The resolved root path.
        root: String,
    },
    /// A fixed User or Workspace source root exists but cannot be used as a
    /// Skill collection directory. It contributes no packages.
    SourceRootInvalid {
        /// The source whose root is unusable.
        source: SkillSource,
        /// The resolved root path.
        root: String,
        /// The structural reason, preserved verbatim.
        #[serde(skip)]
        detail: String,
    },
    /// One candidate package failed Agent Skills validation and is excluded.
    /// Unrelated valid packages in the same source still publish.
    PackageInvalid {
        /// The source the candidate was found under.
        source: SkillSource,
        /// The candidate package directory.
        package: String,
        /// Marker stamp when the entry was readable.
        #[serde(skip_serializing_if = "Option::is_none")]
        revision: Option<String>,
        /// The preserved typed validation cause.
        cause: SkillPackageError,
    },
    /// A host decision has paused this source for the selected target.
    Paused {
        source: SkillSource,
        package: String,
    },
    /// The host could not establish this source's activation decision.
    DecisionUnavailable {
        source: SkillSource,
        package: String,
    },
    /// A usable package with a naming, description, or dependency warning.
    PackageWarning {
        /// The source the package was found under.
        source: SkillSource,
        /// The instruction file as offered.
        package: String,
        /// The validation warning.
        #[serde(skip)]
        detail: String,
    },
    /// Two or more distinct packages in the **same** scope resolve to one
    /// logical Skill identity. The first path wins in discovery precedence.
    DuplicateIdentity {
        /// The scope that defines the identity more than once.
        source: SkillSource,
        /// The contested logical Skill identity.
        name: String,
        /// Every conflicting package root, in canonical order.
        packages: Vec<String>,
    },
    /// A valid package lost the same logical identity to a valid package
    /// from a higher-precedence source. This is intentional shadowing, not
    /// an error.
    Shadowed {
        /// The contested logical Skill identity.
        name: String,
        /// The source that owns the effective package.
        effective_source: SkillSource,
        /// The effective package's `SKILL.md` location.
        effective_location: String,
        /// The source whose package was shadowed.
        shadowed_source: SkillSource,
        /// The shadowed package's `SKILL.md` location.
        shadowed_location: String,
    },
}

impl SkillDiagnostic {
    pub(crate) fn redacted(&self) -> Self {
        let mut fact = self.clone();
        match &mut fact {
            Self::SourceRootInvalid { detail, .. } | Self::PackageWarning { detail, .. } => {
                detail.clear();
            }
            Self::PackageInvalid { cause, .. } => *cause = cause.redacted(),
            _ => {}
        }
        fact
    }

    /// Whether this diagnostic represents a discovery warning.
    #[must_use]
    pub const fn severity(&self) -> SkillDiagnosticSeverity {
        match self {
            Self::SourceRootMissing { .. } => SkillDiagnosticSeverity::Fact,
            Self::Shadowed { .. }
            | Self::SourceRootInvalid { .. }
            | Self::PackageInvalid { .. }
            | Self::Paused { .. }
            | Self::DecisionUnavailable { .. }
            | Self::PackageWarning { .. }
            | Self::DuplicateIdentity { .. } => SkillDiagnosticSeverity::Warning,
        }
    }

    /// The source this diagnostic belongs to, when it belongs to exactly one.
    #[must_use]
    pub const fn source(&self) -> Option<SkillSource> {
        match self {
            Self::SourceRootMissing { source, .. }
            | Self::SourceRootInvalid { source, .. }
            | Self::PackageInvalid { source, .. }
            | Self::Paused { source, .. }
            | Self::DecisionUnavailable { source, .. }
            | Self::PackageWarning { source, .. }
            | Self::DuplicateIdentity { source, .. } => Some(*source),
            Self::Shadowed { .. } => None,
        }
    }
}

impl core::fmt::Display for SkillDiagnostic {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::SourceRootMissing { source, root } => write!(
                formatter,
                "the {source} Skill source root {root:?} does not exist; it contributes no Skills"
            ),
            Self::SourceRootInvalid {
                source,
                root,
                detail,
            } => write!(
                formatter,
                "the {source} Skill source root {root:?} cannot be scanned: {detail}"
            ),
            Self::PackageInvalid {
                source,
                package,
                cause,
                ..
            } => write!(
                formatter,
                "the {source} Skill package {package:?} is excluded: {cause}"
            ),
            Self::Paused { source, package } => {
                write!(formatter, "the {source} Skill {package:?} is paused")
            }
            Self::DecisionUnavailable { source, package } => write!(
                formatter,
                "cannot read the host decision for the {source} Skill {package:?}"
            ),
            Self::PackageWarning {
                source,
                package,
                detail,
            } => write!(
                formatter,
                "the {source} Skill package {package:?}: {detail}"
            ),
            Self::DuplicateIdentity {
                source,
                name,
                packages,
            } => write!(
                formatter,
                "the {source} Skill scope defines {name:?} more than once ({}); the first path wins",
                packages.join(", ")
            ),
            Self::Shadowed {
                name,
                effective_source,
                effective_location,
                shadowed_source,
                shadowed_location,
            } => write!(
                formatter,
                "Skill {name:?} resolves to the {effective_source} package \
                 {effective_location:?}; the {shadowed_source} package {shadowed_location:?} is \
                 shadowed"
            ),
        }
    }
}

/// The provenance record of one effective Skill identity.
///
/// This is generation/inspection metadata. It deliberately never enters the
/// model-facing catalog: a Skill's instructions are not improved by knowing
/// which root won it.
#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
pub struct SkillProvenance {
    /// The effective logical Skill identity.
    pub name: String,
    /// The source that owns the effective package.
    pub source: SkillSource,
    /// The effective package's `SKILL.md` location.
    pub location: String,
    /// Valid same-identity packages that lost the merge, in canonical order.
    pub shadowed: Vec<ShadowedSkill>,
    /// The Agent Plugins package that generated this identity, when one did.
    ///
    /// Plugin provenance sits beside the owning scope rather than replacing it:
    /// the scope stays the physical authority, and this records which
    /// whole-package binding produced the qualified runtime name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<rustx_declarations::plugins::PluginProvenance>,
}

/// One valid package that a higher-precedence source shadowed.
#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
pub struct ShadowedSkill {
    /// The source whose package was shadowed.
    pub source: SkillSource,
    /// The shadowed package's `SKILL.md` location.
    pub location: String,
}
